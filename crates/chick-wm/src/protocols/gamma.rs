//! Lets a program change the colours of outputs, through
//! `wlr-gamma-control-unstable-v1`. One program for each output.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;

use smithay::output::Output;
use smithay::reexports::wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_manager_v1::{
    self as manager, ZwlrGammaControlManagerV1,
};
use smithay::reexports::wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_v1::{
    self as control, ZwlrGammaControlV1,
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};

use crate::state::State;

/// More than any GPU has.
const LARGEST: usize = 1 << 16;

pub struct GammaState {
    controls: Vec<Control>,
}

/// A client that decides about an output.
struct Control {
    object: ZwlrGammaControlV1,
    output: Output,
    /// How many steps each colour has.
    size: usize,
    /// All of red, then green, then blue. `None` until the client sent it.
    table: Option<Vec<u16>>,
}

impl GammaState {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, ZwlrGammaControlManagerV1, _>(1, ());
        Self {
            controls: Vec::new(),
        }
    }

    pub fn remove_output(&mut self, output: &Output) {
        self.controls.retain(|control| {
            let stays = control.output != *output;
            if !stays {
                control.object.failed();
            }
            stays
        });
    }
}

/// The table that changes nothing.
fn neutral(size: usize) -> Vec<u16> {
    let last = size.saturating_sub(1).max(1);
    let ramp = (0..size).map(|step| (step * usize::from(u16::MAX) / last) as u16);
    ramp.clone().chain(ramp.clone()).chain(ramp).collect()
}

/// Reads from the start, wherever the client left its position. This does not
/// work with a pipe, which could block.
fn read_table(file: OwnedFd, size: usize) -> io::Result<Vec<u16>> {
    let mut bytes = vec![0; size * 3 * 2];
    File::from(file).read_exact_at(&mut bytes, 0)?;
    let pairs = bytes.as_chunks::<2>().0.iter();
    Ok(pairs.map(|&pair| u16::from_ne_bytes(pair)).collect())
}

impl State {
    /// For when another program could have changed the tables.
    pub fn restore_gamma(&mut self) {
        for control in &self.protocols.gamma.controls {
            if let Some(table) = &control.table
                && let Err(error) = self.backend.set_gamma(&control.output, table)
            {
                let name = control.output.name();
                tracing::warn!("cannot restore the colours of {name}: {error}");
            }
        }
    }
}

impl GlobalDispatch<ZwlrGammaControlManagerV1, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        manager: New<ZwlrGammaControlManagerV1>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(manager, ());
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwlrGammaControlManagerV1,
        request: manager::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager::Request::GetGammaControl { id, output } = request else {
            return;
        };
        let object = data_init.init(id, ());
        let output = Output::from_resource(&output).filter(|o| state.screen_of(o).is_some());
        let size = output.as_ref().and_then(|o| state.backend.gamma_size(o));
        let controls = &mut state.protocols.gamma.controls;
        match (output, size) {
            (Some(output), Some(size))
                if (2..=LARGEST).contains(&size)
                    && controls.iter().all(|other| other.output != output) =>
            {
                object.gamma_size(size as u32);
                controls.push(Control {
                    object,
                    output,
                    size,
                    table: None,
                });
            }
            _ => object.failed(),
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        object: &ZwlrGammaControlV1,
        request: control::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let control::Request::SetGamma { fd } = request else {
            return;
        };
        let controls = &mut state.protocols.gamma.controls;
        let Some(index) = controls
            .iter()
            .position(|control| control.object == *object)
        else {
            // It was told that it failed.
            return;
        };
        let control = &mut controls[index];
        let table = match read_table(fd, control.size) {
            Ok(table) => table,
            Err(error) => {
                let message = format!("cannot read the gamma table: {error}");
                return object.post_error(control::Error::InvalidGamma, message);
            }
        };
        match state.backend.set_gamma(&control.output, &table) {
            Ok(()) => control.table = Some(table),
            Err(error) => {
                let name = control.output.name();
                tracing::warn!("cannot change the colours of {name}: {error}");
                object.failed();
                controls.swap_remove(index);
            }
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, object: &ZwlrGammaControlV1, _: &()) {
        let controls = &mut state.protocols.gamma.controls;
        if let Some(index) = controls
            .iter()
            .position(|control| control.object == *object)
        {
            let control = controls.swap_remove(index);
            let table = neutral(control.size);
            if control.table.is_some()
                && let Err(error) = state.backend.set_gamma(&control.output, &table)
            {
                let name = control.output.name();
                tracing::warn!("cannot reset the colours of {name}: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_neutral_table_is_a_straight_line() {
        let table = neutral(256);
        assert_eq!(table.len(), 768);
        for ramp in table.chunks(256) {
            assert_eq!((ramp[0], ramp[1], ramp[255]), (0, 257, u16::MAX));
        }
        assert_eq!(neutral(1), [0, 0, 0]);
    }

    #[test]
    fn reads_only_complete_tables() {
        let path = std::env::temp_dir().join(format!("chick-wm-gamma-{}", std::process::id()));
        let values: Vec<u16> = (0..6).map(|value| value * 1000).collect();
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_ne_bytes()).collect();
        std::fs::write(&path, bytes).unwrap();
        let open = || OwnedFd::from(File::open(&path).unwrap());
        assert_eq!(read_table(open(), 2).unwrap(), values);
        assert!(read_table(open(), 3).is_err());
        std::fs::remove_file(&path).unwrap();
        // Would block for ever if it was read normally.
        let (reader, _writer) = io::pipe().unwrap();
        assert!(read_table(reader.into(), 2).is_err());
    }
}
