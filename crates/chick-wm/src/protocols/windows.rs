//! Tells programs which windows there are, through `ext-foreign-toplevel-list-v1`.

use smithay::desktop::Window;
use smithay::reexports::wayland_protocols::ext::foreign_toplevel_list::v1::server::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use smithay::wayland::compositor::with_states;
use smithay::wayland::foreign_toplevel_list::{
    ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
};
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use crate::state::State;

pub struct WindowList {
    list: ForeignToplevelListState,
    /// The ones that are mapped, on any workspace. The oldest comes first.
    known: Vec<(Window, ForeignToplevelHandle)>,
}

impl WindowList {
    pub fn new(list: ForeignToplevelListState) -> Self {
        Self {
            list,
            known: Vec::new(),
        }
    }

    pub fn add(&mut self, window: &Window) {
        let (title, app_id) = names(window);
        let handle = self.list.new_toplevel::<State>(title, app_id);
        self.known.push((window.clone(), handle));
    }

    pub fn remove(&mut self, window: &Window) {
        let mut known = self.known.iter();
        if let Some(index) = known.position(|(other, _)| other == window) {
            let (_, handle) = self.known.remove(index);
            self.list.remove_toplevel(&handle);
        }
    }

    /// Passes on a new title or program name.
    pub fn update(&self, window: &Window) {
        let mut known = self.known.iter();
        if let Some((_, handle)) = known.find(|(other, _)| other == window) {
            let (title, app_id) = names(window);
            if handle.title() != title || handle.app_id() != app_id {
                handle.send_title(&title);
                handle.send_app_id(&app_id);
                handle.send_done();
            }
        }
    }

    /// The window a client means. It can be closed already.
    pub fn get(&self, handle: &ExtForeignToplevelHandleV1) -> Option<&Window> {
        let wanted = ForeignToplevelHandle::from_resource(handle)?.identifier();
        let mut known = self.known.iter();
        let (window, _) = known.find(|(_, handle)| handle.identifier() == wanted)?;
        Some(window)
    }

    /// The oldest one first.
    pub fn all(&self) -> impl DoubleEndedIterator<Item = &Window> {
        self.known.iter().map(|(window, _)| window)
    }

    pub fn contains(&self, window: &Window) -> bool {
        self.known.iter().any(|(other, _)| other == window)
    }
}

/// The title and the program of a window.
pub fn names(window: &Window) -> (String, String) {
    if let Some(surface) = window.x11_surface() {
        return (surface.title(), surface.class());
    }
    let Some(toplevel) = window.toplevel() else {
        return Default::default();
    };
    with_states(toplevel.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>();
        let data = data.and_then(|data| data.lock().ok());
        data.map(|data| {
            let name = |name: &Option<String>| name.clone().unwrap_or_default();
            (name(&data.title), name(&data.app_id))
        })
        .unwrap_or_default()
    })
}

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.protocols.windows.list
    }
}

smithay::delegate_foreign_toplevel_list!(State);
