//! Outputs (monitors).

use smithay_client_toolkit::output::OutputInfo;
use smithay_client_toolkit::reexports::client::protocol::wl_output::Transform;

use crate::scale::Scale;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutputId(pub(crate) u32);

/// A snapshot of an output.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub id: OutputId,
    /// The connector, such as `eDP-1`. Use it to match outputs in config files.
    pub name: Option<String>,
    pub description: Option<String>,
    /// Top-left corner in the compositor's space, in logical pixels.
    pub position: (i32, i32),
    /// In logical pixels, after rotation.
    pub size: (i32, i32),
    /// Can be fractional.
    pub scale: f64,
}

impl Output {
    pub(crate) fn from_info(info: &OutputInfo) -> Self {
        let scale = exact_scale(info);
        let size = info.logical_size.unwrap_or_else(|| {
            let (width, height) = current_mode(info).unwrap_or_default();
            let logical = |length: i32| (f64::from(length) / scale.as_f64()).round() as i32;
            if is_rotated(info.transform) {
                (logical(height), logical(width))
            } else {
                (logical(width), logical(height))
            }
        });
        Self {
            id: OutputId(info.id),
            name: info.name.clone(),
            description: info.description.clone(),
            position: info.logical_position.unwrap_or(info.location),
            size,
            scale: scale.as_f64(),
        }
    }
}

pub(crate) fn exact_scale(info: &OutputInfo) -> Scale {
    Scale::of_output(
        current_mode(info),
        info.logical_size,
        is_rotated(info.transform),
        info.scale_factor,
    )
}

fn current_mode(info: &OutputInfo) -> Option<(i32, i32)> {
    let mode = info.modes.iter().find(|mode| mode.current)?;
    Some(mode.dimensions)
}

fn is_rotated(transform: Transform) -> bool {
    matches!(
        transform,
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
    )
}
