//! Runs on real hardware: the GPU through DRM, input through libinput, and a
//! session from logind or seatd that gives access to both.
//!
//! An output draws when something changed and it has shown the picture before.
//! Until then, `dirty` remembers that there is something to do.

use std::error::Error;
use std::io;
use std::path::PathBuf;

use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::drm::compositor::{FrameFlags, PrimaryPlaneElement};
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements};
use smithay::backend::drm::{
    DrmDevice, DrmDeviceFd, DrmDeviceNotifier, DrmEvent, DrmNode, NodeType,
};
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::input::InputEvent;
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{UdevBackend, UdevEvent, all_gpus, primary_gpu};
use smithay::input::keyboard::LedState;
use smithay::input::pointer::CursorImageStatus;
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Scale};
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::drm::control::{
    Device as _, ModeFlags, ModeTypeFlags, ResourceHandles, connector, crtc,
};
use smithay::reexports::input::Libinput;
use smithay::reexports::rustix::fs::OFlags;
use smithay::utils::{DeviceFd, Physical, Rectangle, Size, Transform};

use super::devices::Devices;
use crate::config::{Config, Input, Output as Settings};
use crate::cursor::Cursors;
use crate::layout::{Available, choose_mode};
use crate::render::{Element, Scene, background};
use crate::state::State;

type Allocator = GbmAllocator<DrmDeviceFd>;
type Exporter = GbmFramebufferExporter<DrmDeviceFd>;

pub struct Backend {
    // The first ones are dropped first. Outputs need the device, and that needs
    // the session.
    heads: Vec<Head>,
    manager: DrmOutputManager<Allocator, Exporter, (), DrmDeviceFd>,
    renderer: GlesRenderer,
    libinput: Libinput,
    devices: Devices,
    cursors: Cursors,
    /// Whether this virtual terminal is the one that is shown.
    active: bool,
    session: LibSeatSession,
}

/// A monitor that shows something.
struct Head {
    connector: connector::Handle,
    output: Output,
    drm: DrmOutput<Allocator, Exporter, (), DrmDeviceFd>,
    /// Whether something changed since the last picture.
    dirty: bool,
    /// Whether the last picture is still on its way to the screen.
    waiting: bool,
    /// Whether that picture was made while the screen was locked.
    locked: bool,
}

pub fn init(loop_handle: &LoopHandle<'static, State>) -> Result<Backend, Box<dyn Error>> {
    let (mut session, notifier) = LibSeatSession::new().map_err(|error| {
        format!("cannot get a session, which needs logind or seatd, and a free terminal: {error}")
    })?;
    let seat = session.seat();

    let path = gpu(&seat)?;
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
    let device = session
        .open(&path, flags)
        .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    tracing::info!("using the GPU at {}", path.display());
    let fd = DrmDeviceFd::new(DeviceFd::from(device));
    let (drm, drm_events) = DrmDevice::new(fd.clone(), true)?;
    let id = drm.device_id();
    let gbm = GbmDevice::new(fd)?;
    let renderer = renderer(gbm.clone())?;

    let node = DrmNode::from_dev_id(id).ok();
    let node = node.and_then(|node| node.node_with_type(NodeType::Render)?.ok());
    let formats = renderer.egl_context().dmabuf_render_formats().clone();
    let manager = DrmOutputManager::new(
        drm,
        GbmAllocator::new(
            gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
        ),
        GbmFramebufferExporter::new(gbm.clone(), node),
        Some(gbm),
        [Fourcc::Argb8888, Fourcc::Abgr8888],
        formats,
    );

    let interface = LibinputSessionInterface::from(session.clone());
    let mut libinput = Libinput::new_with_udev(interface);
    libinput
        .udev_assign_seat(&seat)
        .map_err(|()| format!("cannot use the input devices of {seat}"))?;

    insert(loop_handle, drm_events)?;
    loop_handle
        .insert_source(notifier, |event, (), state| state.on_session_event(event))
        .map_err(|error| error.error)?;
    loop_handle
        .insert_source(UdevBackend::new(&seat)?, move |event, (), state| {
            // A second GPU is not used, whatever happens to it.
            match event {
                UdevEvent::Changed { device_id } if device_id == id => state.scan_outputs(),
                UdevEvent::Removed { device_id } if device_id == id => {
                    tracing::error!("the GPU is gone");
                    state.stop();
                }
                _ => {}
            }
        })
        .map_err(|error| error.error)?;
    loop_handle
        .insert_source(
            LibinputInputBackend::new(libinput.clone()),
            |event, (), state| {
                if let super::Backend::Terminal(terminal) = &mut state.backend {
                    match &event {
                        InputEvent::DeviceAdded { device } => {
                            terminal.devices.add(device, &state.config.input);
                        }
                        InputEvent::DeviceRemoved { device } => terminal.devices.remove(device),
                        _ => {}
                    }
                }
                state.on_input(event);
            },
        )
        .map_err(|error| error.error)?;

    Ok(Backend {
        heads: Vec::new(),
        manager,
        renderer,
        libinput,
        devices: Devices::default(),
        cursors: Cursors::new(),
        active: true,
        session,
    })
}

fn gpu(seat: &str) -> Result<PathBuf, Box<dyn Error>> {
    if let Some(path) = primary_gpu(seat)? {
        return Ok(path);
    }
    let mut all = all_gpus(seat)?.into_iter();
    all.next().ok_or_else(|| "there is no GPU".into())
}

#[allow(unsafe_code)]
fn renderer(gbm: GbmDevice<DrmDeviceFd>) -> Result<GlesRenderer, Box<dyn Error>> {
    // SAFETY: the display keeps its own handle of the device, so the device lives
    // as long as the display does. No other EGL display exists in this process.
    let display = unsafe { EGLDisplay::new(gbm) }?;
    let context = EGLContext::new(&display)?;
    // SAFETY: the context was just made, and nothing else ever uses it. The
    // program draws from one thread.
    Ok(unsafe { GlesRenderer::new(context) }?)
}

fn insert(
    loop_handle: &LoopHandle<'static, State>,
    events: DrmDeviceNotifier,
) -> Result<(), Box<dyn Error>> {
    loop_handle
        .insert_source(events, |event, _, state| match event {
            DrmEvent::VBlank(crtc) => state.on_shown(crtc),
            DrmEvent::Error(error) => tracing::error!("the GPU reports an error: {error}"),
        })
        .map_err(|error| error.error)?;
    Ok(())
}

impl Backend {
    pub fn renderer(&mut self) -> &mut GlesRenderer {
        &mut self.renderer
    }

    pub fn is_shown(&self) -> bool {
        self.active
    }

    pub fn queue_redraw(&mut self) {
        for head in &mut self.heads {
            head.dirty = true;
        }
    }

    pub fn queue_redraw_of(&mut self, output: &Output) {
        let mut heads = self.heads.iter_mut();
        if let Some(head) = heads.find(|head| head.output == *output) {
            head.dirty = true;
        }
    }

    fn crtc_of(&self, output: &Output) -> Option<crtc::Handle> {
        let mut heads = self.heads.iter();
        let head = heads.find(|head| head.output == *output)?;
        Some(head.drm.crtc())
    }

    pub fn gamma_size(&self, output: &Output) -> Option<usize> {
        let info = self.manager.device().get_crtc(self.crtc_of(output)?).ok()?;
        let size = info.gamma_length() as usize;
        (size > 0).then_some(size)
    }

    pub fn set_gamma(&self, output: &Output, table: &[u16]) -> io::Result<()> {
        if !self.active {
            // Another program has the GPU. Done when it is active again.
            return Ok(());
        }
        let crtc = self.crtc_of(output).ok_or(io::ErrorKind::NotFound)?;
        let (red, rest) = table.split_at(table.len() / 3);
        let (green, blue) = rest.split_at(red.len());
        self.manager.device().set_gamma(crtc, red, green, blue)
    }

    pub fn set_leds(&mut self, leds: LedState) {
        self.devices.set_leds(leds);
    }

    pub fn configure_devices(&mut self, input: &Input) {
        self.devices.configure(input);
    }

    pub fn switch_terminal(&mut self, number: i32) {
        if let Err(error) = self.session.change_vt(number) {
            tracing::warn!("cannot switch to terminal {number}: {error}");
        }
    }

    /// The monitors that are plugged in and turned on in the config.
    fn connected(
        &self,
        config: &Config,
    ) -> Result<(ResourceHandles, Vec<connector::Info>), Box<dyn Error>> {
        let device = self.manager.device();
        let resources = device.resource_handles()?;
        let mut all = Vec::new();
        for &handle in resources.connectors() {
            // It can be gone already, such as when a dock is unplugged.
            let Ok(info) = device.get_connector(handle, true) else {
                continue;
            };
            let settings = config.outputs.get(&info.to_string());
            if info.state() == connector::State::Connected
                && settings.is_none_or(|settings| settings.enabled)
            {
                all.push(info);
            }
        }
        Ok((resources, all))
    }

    fn connect(
        &mut self,
        resources: &ResourceHandles,
        info: &connector::Info,
        settings: &Settings,
    ) -> Result<Output, Box<dyn Error>> {
        let name = info.to_string();
        let modes: Vec<_> = info
            .modes()
            .iter()
            .filter(|mode| !mode.flags().contains(ModeFlags::INTERLACE))
            .copied()
            .collect();
        let available: Vec<Available> = modes
            .iter()
            .map(|mode| Available {
                size: mode.size(),
                refresh: OutputMode::from(*mode).refresh,
                preferred: mode.mode_type().contains(ModeTypeFlags::PREFERRED),
            })
            .collect();
        let (index, exact) =
            choose_mode(&available, settings.mode).ok_or("the monitor has no modes")?;
        let mode = modes[index];
        if let Some(wanted) = settings.mode.filter(|_| !exact) {
            tracing::warn!("{name} does not have the mode {wanted}");
        }

        // The part of the GPU that sends the picture. Not each can reach each
        // connector.
        let device = self.manager.device();
        let encoders = info.encoders().iter();
        let crtc = encoders
            .filter_map(|&encoder| device.get_encoder(encoder).ok())
            .flat_map(|encoder| resources.filter_crtcs(encoder.possible_crtcs()))
            .find(|crtc| self.heads.iter().all(|head| head.drm.crtc() != *crtc))
            .ok_or("the GPU cannot drive this many monitors")?;

        let (width, height) = info.size().unwrap_or_default();
        let output = Output::new(
            name,
            PhysicalProperties {
                size: (width as i32, height as i32).into(),
                subpixel: info.subpixel().into(),
                make: "Unknown".to_owned(),
                model: "Unknown".to_owned(),
            },
        );
        let shown = OutputMode::from(mode);
        output.change_current_state(
            Some(shown),
            Some(Transform::Normal),
            Some(Scale::Fractional(settings.scale)),
            None,
        );
        output.set_preferred(shown);
        tracing::info!(
            "{} shows {}x{} at {} Hz",
            output.name(),
            shown.size.w,
            shown.size.h,
            f64::from(shown.refresh) / 1000.0
        );

        let drm = self.manager.initialize_output(
            crtc,
            mode,
            &[info.handle()],
            &output,
            None,
            &mut self.renderer,
            // The others show black for a moment, if the GPU needs them to change.
            &DrmOutputRenderElements::<GlesRenderer, Element>::default(),
        )?;
        self.heads.push(Head {
            connector: info.handle(),
            output: output.clone(),
            drm,
            dirty: true,
            waiting: false,
            locked: false,
        });
        Ok(output)
    }
}

impl State {
    /// Follows what is plugged in.
    pub fn scan_outputs(&mut self) {
        let super::Backend::Terminal(terminal) = &mut self.backend else {
            return;
        };
        if !terminal.active {
            // Done when it is active again.
            return;
        }
        let (resources, connected) = match terminal.connected(&self.config) {
            Ok(found) => found,
            Err(error) => return tracing::error!("cannot look for monitors: {error}"),
        };
        // First the ones that are gone, because others can need their place.
        let is_there = |head: &mut Head| {
            let mut all = connected.iter();
            all.any(|info| info.handle() == head.connector)
        };
        let gone: Vec<Head> = terminal.heads.extract_if(.., |h| !is_there(h)).collect();
        for Head { output, drm, .. } in gone {
            drop(drm);
            self.remove_output(&output);
        }
        for info in connected {
            let super::Backend::Terminal(terminal) = &mut self.backend else {
                return;
            };
            if terminal.heads.iter().any(|h| h.connector == info.handle()) {
                continue;
            }
            let settings = self.config.outputs.get(&info.to_string());
            let settings = settings.cloned().unwrap_or_default();
            match terminal.connect(&resources, &info, &settings) {
                Ok(output) => self.add_output(output),
                Err(error) => tracing::error!("cannot use {info}: {error}"),
            }
        }
    }

    /// Follows new settings. An output that needs another mode is taken away, and
    /// comes back with it.
    pub fn reset_outputs(&mut self, old: &Config) {
        let super::Backend::Terminal(terminal) = &mut self.backend else {
            return;
        };
        let config = &self.config;
        let settings = |config: &Config, head: &Head| {
            let settings = config.outputs.get(&head.output.name());
            settings.cloned().unwrap_or_default()
        };
        let other_mode = |head: &mut Head| settings(old, head).mode != settings(config, head).mode;
        let gone: Vec<Head> = terminal.heads.extract_if(.., other_mode).collect();
        for head in &mut terminal.heads {
            let scale = settings(config, head).scale;
            if head.output.current_scale().fractional_scale() != scale {
                let scale = Some(Scale::Fractional(scale));
                head.output.change_current_state(None, None, scale, None);
            }
        }
        for Head { output, drm, .. } in gone {
            drop(drm);
            self.remove_output(&output);
        }
        // This also finds the ones that are turned on or off now.
        self.scan_outputs();
        self.restore_gamma();
    }

    fn on_session_event(&mut self, event: SessionEvent) {
        let super::Backend::Terminal(terminal) = &mut self.backend else {
            return;
        };
        match event {
            SessionEvent::PauseSession => {
                tracing::debug!("another terminal is shown");
                terminal.active = false;
                terminal.libinput.suspend();
                terminal.manager.pause();
                self.confirm_lock();
                // Nobody tells when they are released. For buttons, libinput does.
                self.end_drag();
                self.release_keys();
            }
            SessionEvent::ActivateSession => {
                tracing::debug!("this terminal is shown again");
                terminal.active = true;
                if terminal.libinput.resume().is_err() {
                    tracing::error!("cannot use the input devices again");
                }
                // The other program can have used the outputs in another way.
                if let Err(error) = terminal.manager.activate(true) {
                    tracing::error!("cannot use the GPU again: {error}");
                }
                for head in &mut terminal.heads {
                    head.waiting = false;
                    head.dirty = true;
                }
                self.scan_outputs();
                self.restore_gamma();
            }
        }
    }

    /// The last picture of an output is on the screen now.
    fn on_shown(&mut self, crtc: crtc::Handle) {
        let super::Backend::Terminal(terminal) = &mut self.backend else {
            return;
        };
        let mut heads = terminal.heads.iter_mut();
        if let Some(head) = heads.find(|head| head.drm.crtc() == crtc) {
            head.waiting = false;
            if let Err(error) = head.drm.frame_submitted() {
                tracing::warn!("cannot finish a picture: {error}");
                head.dirty = true;
            } else if head.locked {
                let output = head.output.clone();
                self.on_covered(&output);
            }
        }
    }

    /// Draws the outputs that need it. To be called whenever the program is about
    /// to wait.
    pub fn redraw(&mut self) {
        let ready = |head: &Head| head.dirty && !head.waiting;
        let super::Backend::Terminal(terminal) = &self.backend else {
            return;
        };
        if !terminal.active || !terminal.heads.iter().any(ready) {
            return;
        }
        self.refresh_pointer();
        for index in 0.. {
            let super::Backend::Terminal(terminal) = &mut self.backend else {
                return;
            };
            let Some(head) = terminal.heads.get_mut(index) else {
                return;
            };
            if !ready(head) {
                continue;
            }
            head.dirty = false;
            let output = head.output.clone();
            self.drawn_at = self.now();
            self.update_backdrop(&output);
            let result = self.draw(index);
            self.keep_moving(&output, matches!(result, Ok(true)));
            match result {
                Ok(true) => self.send_frames(&output),
                Ok(false) => self.send_frames_soon(&output),
                Err(error) => {
                    tracing::error!("cannot draw on {}: {error}", output.name());
                    self.send_frames_soon(&output);
                }
            }
        }
    }

    /// Returns whether anything changed.
    fn draw(&mut self, index: usize) -> Result<bool, Box<dyn Error>> {
        let super::Backend::Terminal(terminal) = &mut self.backend else {
            return Ok(false);
        };
        let Backend {
            heads,
            renderer,
            cursors,
            ..
        } = &mut **terminal;
        let head = &mut heads[index];
        let mut screens = self.screens.iter();
        let Some(screen) = screens.find(|screen| screen.output == head.output) else {
            return Ok(false);
        };
        let size: Size<i32, Physical> = head
            .output
            .current_mode()
            .map(|mode| mode.size)
            .unwrap_or_default();
        let named_cursor = match &self.cursor {
            CursorImageStatus::Named(icon) => {
                Some(cursors.get(*icon, head.output.current_scale().integer_scale()))
            }
            _ => None,
        };
        let pointer = self.seat.get_pointer();
        let scene = Scene {
            screens: &self.screens,
            screen,
            layers: &self.layers,
            menus: &self.x11.menus,
            now: self.drawn_at,
            lock: self.lock.as_ref(),
            cursor: &self.cursor,
            named_cursor,
            pointer: pointer.map(|p| p.current_location()).unwrap_or_default(),
            region: Rectangle::from_size(size),
        };
        let elements = scene.elements(renderer);
        let background = background(
            self.lock.as_ref(),
            screen.has_fullscreen(),
            &self.theme.colors,
        );
        // The other planes save little, and some drivers cannot combine them with
        // the one for the cursor.
        let flags =
            FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT;
        let frame = head
            .drm
            .render_frame(renderer, &elements, background, flags)?;
        if frame.needs_sync()
            && let PrimaryPlaneElement::Swapchain(element) = &frame.primary_element
        {
            element.sync.wait()?;
        }
        let changed = !frame.is_empty;
        drop(frame);
        if changed {
            head.drm.queue_frame(())?;
            head.waiting = true;
            head.locked = self.lock.is_some();
        } else if self.lock.is_some() {
            // It shows this already.
            let output = head.output.clone();
            self.on_covered(&output);
        }
        Ok(changed)
    }
}
