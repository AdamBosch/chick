//! Formats of pictures, and how PipeWire talks about them.

use std::io::Cursor;

use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::video::VideoFormat;
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{ChoiceValue, Object, Property, PropertyFlags, Value};
use pipewire::spa::sys;
use pipewire::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes};
use smithay_client_toolkit::reexports::client::protocol::wl_shm;

/// The modifier of a buffer whose layout only the driver knows.
pub const INVALID_MODIFIER: u64 = 0x00ff_ffff_ffff_ffff;

/// A layout of 4 bytes per pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    /// As in `drm_fourcc.h`.
    pub fourcc: u32,
    /// The same for PipeWire, which names the bytes in memory order.
    video: VideoFormat,
    alpha: bool,
}

const fn format(code: &[u8; 4], video: VideoFormat, alpha: bool) -> Format {
    Format {
        fourcc: u32::from_le_bytes(*code),
        video,
        alpha,
    }
}

/// The best first.
const FORMATS: [Format; 8] = [
    format(b"XR24", VideoFormat::BGRx, false),
    format(b"XB24", VideoFormat::RGBx, false),
    format(b"AR24", VideoFormat::BGRA, true),
    format(b"AB24", VideoFormat::RGBA, true),
    // With 10 bits for each colour.
    format(b"XR30", VideoFormat::xRGB_210LE, false),
    format(b"XB30", VideoFormat::xBGR_210LE, false),
    format(b"AR30", VideoFormat::ARGB_210LE, true),
    format(b"AB30", VideoFormat::ABGR_210LE, true),
];

impl Format {
    pub fn from_fourcc(fourcc: u32) -> Option<Self> {
        FORMATS.into_iter().find(|format| format.fourcc == fourcc)
    }

    /// `wl_shm` has other numbers for the two oldest formats.
    pub fn from_shm(format: wl_shm::Format) -> Option<Self> {
        Self::from_fourcc(match format {
            wl_shm::Format::Argb8888 => u32::from_le_bytes(*b"AR24"),
            wl_shm::Format::Xrgb8888 => u32::from_le_bytes(*b"XR24"),
            other => other.into(),
        })
    }

    pub fn to_shm(self) -> Option<wl_shm::Format> {
        match &self.fourcc.to_le_bytes() {
            b"AR24" => Some(wl_shm::Format::Argb8888),
            b"XR24" => Some(wl_shm::Format::Xrgb8888),
            _ => wl_shm::Format::try_from(self.fourcc).ok(),
        }
    }

    fn place(self) -> Option<usize> {
        FORMATS.iter().position(|format| *format == self)
    }
}

/// What the compositor can write its pictures to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Constraints {
    pub size: (u32, u32),
    /// For shared memory.
    pub shm: Vec<Format>,
    /// For memory of the GPU, with modifiers.
    pub gpu: Vec<(Format, Vec<u64>)>,
    /// The GPU, as a device number.
    pub device: Option<u64>,
}

impl Constraints {
    /// Sorts the formats, and removes those that make no sense.
    ///
    /// Outputs are not see-through, and may leave anything in the alpha channel.
    pub fn tidy(&mut self, is_window: bool) {
        let keep = |formats: &[Format], format: Format| {
            is_window || !format.alpha || formats.iter().all(|format| format.alpha)
        };
        let shm = self.shm.clone();
        self.shm.retain(|&format| keep(&shm, format));
        self.shm.sort_by_key(|format| format.place());
        self.shm.dedup();
        let gpu: Vec<Format> = self.gpu.iter().map(|(format, _)| *format).collect();
        self.gpu
            .retain(|(format, modifiers)| keep(&gpu, *format) && !modifiers.is_empty());
        self.gpu.sort_by_key(|(format, _)| format.place());
        self.gpu.dedup_by_key(|(format, _)| *format);
    }
}

/// What the other program chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    pub format: Format,
    pub size: (u32, u32),
    /// Pictures per second at most, if there is a limit.
    pub rate: Option<(u32, u32)>,
    pub memory: Memory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Memory {
    Shared,
    Gpu(u64),
    /// One of these modifiers, which we have to decide.
    Undecided(Vec<u64>),
}

/// A property without flags.
fn property(key: u32, value: Value) -> Property {
    Property::new(key, value)
}

fn id(value: u32) -> Value {
    Value::Id(Id(value))
}

/// Offers a format. Without `modifiers` it is in shared memory. If there is only
/// one that is `decided`, buffers with it are sure to work.
pub fn offer(
    format: Format,
    (width, height): (u32, u32),
    rate: u32,
    modifiers: &[u64],
    decided: bool,
) -> Vec<u8> {
    let mut properties = vec![
        property(
            FormatProperties::MediaType.as_raw(),
            id(MediaType::Video.as_raw()),
        ),
        property(
            FormatProperties::MediaSubtype.as_raw(),
            id(MediaSubtype::Raw.as_raw()),
        ),
        property(
            FormatProperties::VideoFormat.as_raw(),
            id(format.video.as_raw()),
        ),
    ];
    let numbers: Vec<i64> = modifiers.iter().map(|&modifier| modifier as i64).collect();
    if let Some(&first) = numbers.first() {
        let mut flags = PropertyFlags::MANDATORY;
        let value = if decided {
            Value::Long(first)
        } else {
            flags |= PropertyFlags::DONT_FIXATE;
            let choice = ChoiceEnum::Enum {
                default: first,
                alternatives: numbers,
            };
            Value::Choice(ChoiceValue::Long(Choice(ChoiceFlags::empty(), choice)))
        };
        properties.push(Property {
            key: FormatProperties::VideoModifier.as_raw(),
            flags,
            value,
        });
    }
    let fraction = |num| Fraction { num, denom: 1 };
    let most = ChoiceEnum::Range {
        default: fraction(rate),
        min: fraction(1),
        max: fraction(rate),
    };
    properties.extend([
        property(
            FormatProperties::VideoSize.as_raw(),
            Value::Rectangle(Rectangle { width, height }),
        ),
        // Pictures only come when something changed.
        property(
            FormatProperties::VideoFramerate.as_raw(),
            Value::Fraction(fraction(0)),
        ),
        property(
            FormatProperties::VideoMaxFramerate.as_raw(),
            Value::Choice(ChoiceValue::Fraction(Choice(ChoiceFlags::empty(), most))),
        ),
    ]);
    write(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties,
    })
}

/// Describes the buffers that will be there.
pub fn buffers(planes: usize, gpu: bool) -> Vec<u8> {
    let number = |value: usize| Value::Int(i32::try_from(value).unwrap_or(i32::MAX));
    let kind = if gpu {
        sys::SPA_DATA_DmaBuf
    } else {
        sys::SPA_DATA_MemFd
    };
    let count = ChoiceEnum::Range {
        default: 4,
        min: 2,
        max: 16,
    };
    let kinds = ChoiceEnum::Flags {
        default: 1 << kind,
        flags: Vec::new(),
    };
    let choice = |choice| Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), choice)));
    write(Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![
            property(sys::SPA_PARAM_BUFFERS_buffers, choice(count)),
            property(sys::SPA_PARAM_BUFFERS_blocks, number(planes)),
            property(sys::SPA_PARAM_BUFFERS_dataType, choice(kinds)),
        ],
    })
}

/// Asks for space for something that is sent along with each picture.
pub fn meta(kind: u32, size: usize) -> Vec<u8> {
    write(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            property(sys::SPA_PARAM_META_type, id(kind)),
            property(sys::SPA_PARAM_META_size, Value::Int(size as i32)),
        ],
    })
}

/// Empty if it cannot be written, which does not happen for the objects here.
fn write(object: Object) -> Vec<u8> {
    let written = PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(object));
    written.map_or_else(|_| Vec::new(), |(cursor, _)| cursor.into_inner())
}

/// Some programs send a value as a choice between one thing.
fn settled(value: &Value) -> Value {
    match value {
        Value::Choice(ChoiceValue::Id(Choice(_, ChoiceEnum::None(id)))) => Value::Id(*id),
        Value::Choice(ChoiceValue::Rectangle(Choice(_, ChoiceEnum::None(size)))) => {
            Value::Rectangle(*size)
        }
        Value::Choice(ChoiceValue::Fraction(Choice(_, ChoiceEnum::None(rate)))) => {
            Value::Fraction(*rate)
        }
        other => other.clone(),
    }
}

/// Reads what was chosen. `None` if it is not one of our formats.
pub fn read(bytes: &[u8]) -> Option<Negotiated> {
    let (_, Value::Object(object)) = PodDeserializer::deserialize_any_from(bytes).ok()? else {
        return None;
    };
    let find = |key: FormatProperties| {
        let mut properties = object.properties.iter();
        properties.find(|property| property.key == key.as_raw())
    };
    let Value::Id(video) = settled(&find(FormatProperties::VideoFormat)?.value) else {
        return None;
    };
    let mut formats = FORMATS.into_iter();
    let format = formats.find(|format| format.video.as_raw() == video.0)?;
    let Value::Rectangle(size) = settled(&find(FormatProperties::VideoSize)?.value) else {
        return None;
    };
    let rate =
        find(FormatProperties::VideoMaxFramerate).and_then(|rate| match settled(&rate.value) {
            Value::Fraction(rate) => {
                (rate.num > 0 && rate.denom > 0).then_some((rate.num, rate.denom))
            }
            _ => None,
        });
    let memory = match find(FormatProperties::VideoModifier) {
        None => Memory::Shared,
        Some(property) => {
            let mut modifiers = match &property.value {
                Value::Long(modifier) => vec![*modifier as u64],
                Value::Choice(ChoiceValue::Long(Choice(_, choice))) => match choice {
                    ChoiceEnum::None(modifier) => vec![*modifier as u64],
                    ChoiceEnum::Enum {
                        default,
                        alternatives,
                    } => {
                        let all = std::iter::once(default).chain(alternatives);
                        all.map(|&modifier| modifier as u64).collect()
                    }
                    _ => return None,
                },
                _ => return None,
            };
            let mut seen = Vec::new();
            modifiers.retain(|modifier| {
                let new = !seen.contains(modifier);
                seen.push(*modifier);
                new
            });
            if property.flags.contains(PropertyFlags::DONT_FIXATE) {
                Memory::Undecided(modifiers)
            } else {
                Memory::Gpu(*modifiers.first()?)
            }
        }
    };
    Some(Negotiated {
        format,
        size: (size.width, size.height),
        rate,
        memory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(code: &[u8; 4]) -> Format {
        Format::from_fourcc(u32::from_le_bytes(*code)).unwrap()
    }

    #[test]
    fn knows_formats_of_shared_memory() {
        for (shm, fourcc) in [
            (wl_shm::Format::Xrgb8888, b"XR24"),
            (wl_shm::Format::Argb8888, b"AR24"),
            (wl_shm::Format::Xbgr8888, b"XB24"),
            (wl_shm::Format::Xrgb2101010, b"XR30"),
        ] {
            assert_eq!(Format::from_shm(shm), Some(code(fourcc)));
            assert_eq!(code(fourcc).to_shm(), Some(shm));
        }
        assert_eq!(Format::from_shm(wl_shm::Format::Rgb565), None);
    }

    #[test]
    fn prefers_opaque_formats_for_outputs() {
        let given = Constraints {
            size: (1, 1),
            shm: vec![code(b"AR24"), code(b"XB24"), code(b"XR24"), code(b"XR24")],
            gpu: vec![
                (code(b"AR24"), vec![1]),
                (code(b"XB24"), vec![]),
                (code(b"XR24"), vec![1]),
            ],
            device: None,
        };
        let mut output = given.clone();
        output.tidy(false);
        assert_eq!(output.shm, [code(b"XR24"), code(b"XB24")]);
        assert_eq!(output.gpu, [(code(b"XR24"), vec![1])]);
        let mut window = given;
        window.tidy(true);
        assert_eq!(window.shm.len(), 3);
        assert_eq!(window.gpu.len(), 2);
        // Better than nothing.
        let mut only = Constraints {
            shm: vec![code(b"AR24")],
            ..Constraints::default()
        };
        only.tidy(false);
        assert_eq!(only.shm, [code(b"AR24")]);
    }

    /// What it looks like after PipeWire has settled on the default rate.
    fn settle(pod: &[u8]) -> Vec<u8> {
        let (_, value) = PodDeserializer::deserialize_any_from(pod).unwrap();
        let Value::Object(mut object) = value else {
            panic!("not an object");
        };
        for property in &mut object.properties {
            if let Value::Choice(ChoiceValue::Fraction(Choice(_, choice))) = &property.value
                && let ChoiceEnum::Range { default, .. } = choice
            {
                property.value = Value::Fraction(*default);
            }
        }
        write(object)
    }

    #[test]
    fn reads_what_it_offers() {
        let read_back = |modifiers: &[u64], decided| {
            let pod = offer(code(b"XR24"), (640, 480), 60, modifiers, decided);
            read(&settle(&pod)).unwrap()
        };
        let shared = read_back(&[], false);
        let expected = Negotiated {
            format: code(b"XR24"),
            size: (640, 480),
            rate: Some((60, 1)),
            memory: Memory::Shared,
        };
        assert_eq!(shared, expected);
        let two = [INVALID_MODIFIER, 0x0200_0000_0000_0001];
        assert_eq!(read_back(&two, false).memory, Memory::Undecided(two.into()));
        assert_eq!(read_back(&two[1..], true).memory, Memory::Gpu(two[1]));
    }

    #[test]
    fn reads_choices_of_one_thing() {
        // GStreamer sends them like this.
        let pod = offer(code(b"XR24"), (640, 480), 60, &[7], true);
        let (_, value) = PodDeserializer::deserialize_any_from(&settle(&pod)).unwrap();
        let Value::Object(mut object) = value else {
            panic!("not an object");
        };
        fn one<T: pipewire::spa::pod::CanonicalFixedSizedPod>(value: T) -> Choice<T> {
            Choice(ChoiceFlags::empty(), ChoiceEnum::None(value))
        }
        for property in &mut object.properties {
            property.value = Value::Choice(match property.value {
                Value::Id(value) => ChoiceValue::Id(one(value)),
                Value::Long(value) => ChoiceValue::Long(one(value)),
                Value::Rectangle(value) => ChoiceValue::Rectangle(one(value)),
                Value::Fraction(value) => ChoiceValue::Fraction(one(value)),
                ref other => panic!("{other:?}"),
            });
        }
        let found = read(&write(object)).unwrap();
        assert_eq!((found.format, found.size), (code(b"XR24"), (640, 480)));
        assert_eq!((found.rate, found.memory), (Some((60, 1)), Memory::Gpu(7)));
    }

    #[test]
    fn refuses_other_things() {
        assert_eq!(read(&[]), None);
        assert_eq!(read(&buffers(1, false)), None);
        assert!(!meta(1, 8).is_empty());
    }
}
