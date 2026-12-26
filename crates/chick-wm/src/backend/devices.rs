//! Settings of mice, touchpads and keyboards.

use smithay::input::keyboard::LedState;
use smithay::reexports::input::{AccelProfile, Device, DeviceCapability, Led};

use crate::config::{Acceleration, Input};

/// Keyboards with lights, such as for caps lock.
#[derive(Default)]
pub struct Keyboards {
    devices: Vec<Device>,
    leds: LedState,
}

impl Keyboards {
    pub fn add(&mut self, device: &Device) {
        if device.has_capability(DeviceCapability::Keyboard) {
            let mut device = device.clone();
            device.led_update(Led::from(self.leds));
            self.devices.push(device);
        }
    }

    pub fn remove(&mut self, device: &Device) {
        self.devices.retain(|other| other != device);
    }

    pub fn set_leds(&mut self, leds: LedState) {
        self.leds = leds;
        for device in &mut self.devices {
            device.led_update(Led::from(leds));
        }
    }
}

/// Applies the config to a device that was just plugged in.
pub fn configure(device: &mut Device, input: &Input) {
    if !device.has_capability(DeviceCapability::Pointer) {
        return;
    }
    // Only touchpads can tap.
    let taps = device.config_tap_finger_count() > 0;
    let (speed, acceleration, natural) = if taps {
        let touchpad = &input.touchpad;
        (
            touchpad.speed,
            touchpad.acceleration,
            touchpad.natural_scroll,
        )
    } else {
        let mouse = &input.mouse;
        (mouse.speed, mouse.acceleration, mouse.natural_scroll)
    };
    let profile = match acceleration {
        Acceleration::Adaptive => AccelProfile::Adaptive,
        Acceleration::Flat => AccelProfile::Flat,
    };
    let mut results = Vec::new();
    if device.config_accel_is_available() {
        results.push(("acceleration", device.config_accel_set_profile(profile)));
        results.push(("speed", device.config_accel_set_speed(speed)));
    }
    if device.config_scroll_has_natural_scroll() {
        let result = device.config_scroll_set_natural_scroll_enabled(natural);
        results.push(("natural_scroll", result));
    }
    if taps {
        let touchpad = &input.touchpad;
        results.extend([
            ("tap", device.config_tap_set_enabled(touchpad.tap)),
            (
                "tap_and_drag",
                device.config_tap_set_drag_enabled(touchpad.tap_and_drag),
            ),
            (
                "drag_lock",
                device.config_tap_set_drag_lock_enabled(touchpad.drag_lock),
            ),
        ]);
        if device.config_dwt_is_available() {
            let result = device.config_dwt_set_enabled(touchpad.disable_while_typing);
            results.push(("disable_while_typing", result));
        }
    }
    for (setting, result) in results {
        if let Err(error) = result {
            tracing::warn!("cannot set `{setting}` of {}: {error:?}", device.name());
        }
    }
}
