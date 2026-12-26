//! Finds and decodes icons. Everything here comes from other programs, so all
//! sizes are checked, and what does not work is only logged.

use std::collections::HashSet;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbImage, RgbaImage};
use resvg::{tiny_skia, usvg};

/// The largest scale to have enough pixels for.
const LARGEST_SCALE: u32 = 3;
const LARGEST_FILE: u64 = 32 << 20;
const LARGEST_SIDE: u32 = 8192;
const MOST_MEMORY: u64 = 256 << 20;

/// A decoded icon, not much larger than it will be shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub pixels: RgbaImage,
    /// It has only a shape, and should be drawn in the colour of the text.
    pub symbolic: bool,
}

/// An image that came with the notification.
#[derive(Debug, Clone, Default)]
pub struct RawImage {
    pub width: i32,
    pub height: i32,
    /// Bytes from one row to the next.
    pub stride: i32,
    pub has_alpha: bool,
    pub bits: i32,
    pub channels: i32,
    pub data: Vec<u8>,
}

/// How the user wants icons.
#[derive(Debug, Clone, PartialEq)]
pub struct Loader {
    /// In logical pixels. 0 is for none.
    pub size: u32,
    pub theme: String,
}

impl Loader {
    /// An image that came with the notification.
    pub fn raw(&self, image: RawImage) -> Option<Picture> {
        if self.size == 0 {
            return None;
        }
        let size = (image.width, image.height);
        let Some(pixels) = decode_raw(image) else {
            tracing::warn!("ignoring a malformed image of {size:?} pixels");
            return None;
        };
        Some(Picture {
            pixels: self.shrink(pixels),
            symbolic: false,
        })
    }

    /// A path, a `file://` address or a name in the icon theme.
    pub fn named(&self, name: &str) -> Option<Picture> {
        if self.size == 0 || name.is_empty() {
            return None;
        }
        let path = match name.strip_prefix("file://") {
            Some(path) => Some(decode_percent(path)),
            None if name.starts_with('/') => Some(name.into()),
            None => find(&base_directories(), &self.theme, name, self.pixels()),
        };
        let Some(path) = path else {
            tracing::debug!("no icon named {name:?}");
            return None;
        };
        match self.load(&path) {
            Ok(picture) => Some(picture),
            Err(error) => {
                tracing::warn!("cannot show the icon {}: {error}", path.display());
                None
            }
        }
    }

    /// The longer side of what is kept, in physical pixels.
    fn pixels(&self) -> u32 {
        self.size * LARGEST_SCALE
    }

    fn load(&self, path: &Path) -> Result<Picture, String> {
        // Opening a pipe or a device could block forever.
        let info = fs::metadata(path).map_err(|error| error.to_string())?;
        if !info.is_file() || info.len() > LARGEST_FILE {
            return Err("not a file, or too large".into());
        }
        let data = fs::read(path).map_err(|error| error.to_string())?;
        let is_svg = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
        let pixels = if is_svg {
            draw_svg(&data, self.pixels())?
        } else {
            decode(data).map_err(|error| error.to_string())?
        };
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        Ok(Picture {
            pixels: self.shrink(pixels),
            symbolic: name.ends_with("-symbolic"),
        })
    }

    fn shrink(&self, pixels: RgbaImage) -> RgbaImage {
        let largest = self.pixels();
        if pixels.width() <= largest && pixels.height() <= largest {
            return pixels;
        }
        let image = DynamicImage::from(pixels);
        image.resize(largest, largest, FilterType::Triangle).into()
    }
}

/// Fits a picture into a square, keeping its shape. At least 1 on each side.
pub fn fit((width, height): (u32, u32), side: f32) -> (f32, f32) {
    let longer = width.max(height).max(1) as f32;
    let fit = |length: u32| (side * length as f32 / longer).round().max(1.0);
    (fit(width), fit(height))
}

fn decode_raw(image: RawImage) -> Option<RgbaImage> {
    let side = |length: i32| {
        let length = u32::try_from(length).ok()?;
        (1..=LARGEST_SIDE).contains(&length).then_some(length)
    };
    let (width, height) = (side(image.width)?, side(image.height)?);
    let channels = if image.has_alpha { 4 } else { 3 };
    if image.bits != 8 || image.channels != channels {
        return None;
    }
    let row = width as usize * channels as usize;
    let stride = usize::try_from(image.stride).ok().filter(|s| *s >= row)?;
    // The last row may leave out the unused bytes at its end.
    let needed = stride * (height as usize - 1) + row;
    let data = image.data.get(..needed)?;
    let pixels: Vec<u8> = data
        .chunks(stride)
        .flat_map(|r| &r[..row])
        .copied()
        .collect();
    if image.has_alpha {
        RgbaImage::from_raw(width, height, pixels)
    } else {
        let image = RgbImage::from_raw(width, height, pixels)?;
        Some(DynamicImage::from(image).into_rgba8())
    }
}

fn decode(data: Vec<u8>) -> image::ImageResult<RgbaImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(LARGEST_SIDE);
    limits.max_image_height = Some(LARGEST_SIDE);
    limits.max_alloc = Some(MOST_MEMORY);
    // Go by the content, since file names are often wrong.
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image.into_rgba8())
}

fn draw_svg(data: &[u8], side: u32) -> Result<RgbaImage, String> {
    let mut resolvers = usvg::Resolvers::default();
    // Or it could make this read any file, also one without an end.
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);
    let tree = usvg::Tree::from_data(data, &usvg::Options::default(), &resolvers);
    let tree = tree.map_err(|error| error.to_string())?;
    let size = tree.size();
    let scale = side as f32 / size.width().max(size.height());
    let length = |length: f32| ((length * scale).round() as u32).clamp(1, side);
    let (width, height) = (length(size.width()), length(size.height()));
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or("bad size")?;
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let pixels = pixmap.pixels().iter().flat_map(|pixel| {
        let color = pixel.demultiply();
        [color.red(), color.green(), color.blue(), color.alpha()]
    });
    RgbaImage::from_raw(width, height, pixels.collect()).ok_or("bad size".into())
}

/// Turns `%20` into a space, and so on.
fn decode_percent(text: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let hex = |digit: &u8| char::from(*digit).to_digit(16);
        let decoded = match after {
            [a, b, ..] if *first == b'%' => hex(a).zip(hex(b)),
            _ => None,
        };
        match decoded {
            Some((high, low)) => {
                bytes.push((high * 16 + low) as u8);
                rest = &after[2..];
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    std::ffi::OsString::from_vec(bytes).into()
}

/// Where icon themes are installed, the most important first.
fn base_directories() -> Vec<PathBuf> {
    let absolute = |name| {
        let path = std::env::var_os(name).map(PathBuf::from);
        path.filter(|path| path.is_absolute())
    };
    let home = absolute("HOME");
    let data = absolute("XDG_DATA_HOME");
    let data = data.or_else(|| Some(home.as_ref()?.join(".local/share")));
    let shared = std::env::var_os("XDG_DATA_DIRS").filter(|value| !value.is_empty());
    let shared = shared.unwrap_or("/usr/local/share:/usr/share".into());

    let mut bases: Vec<PathBuf> = home.map(|home| home.join(".icons")).into_iter().collect();
    bases.extend(data.map(|data| data.join("icons")));
    let shared: Vec<PathBuf> = std::env::split_paths(&shared).collect();
    bases.extend(shared.iter().map(|path| path.join("icons")));
    // Without a theme, for old programs.
    bases.extend(shared.iter().map(|path| path.join("pixmaps")));
    bases
}

/// Looks for an icon in the theme, those it builds on, and outside of themes.
fn find(bases: &[PathBuf], theme: &str, name: &str, pixels: u32) -> Option<PathBuf> {
    if name.contains('/') {
        return None;
    }
    let mut themes = vec![theme.to_owned()];
    let mut seen = HashSet::new();
    let mut next = 0;
    while let Some(theme) = themes.get(next).cloned() {
        next += 1;
        if theme.contains('/') || !seen.insert(theme.clone()) {
            continue;
        }
        let index = (bases.iter())
            .find_map(|base| fs::read_to_string(base.join(&theme).join("index.theme")).ok())
            .map(|text| Index::parse(&text));
        let Some(index) = index else {
            continue;
        };
        if let Some(path) = index.find(bases, &theme, name, pixels) {
            return Some(path);
        }
        themes.extend(index.parents);
    }
    if !seen.contains("hicolor")
        && let Some(path) = find(bases, "hicolor", name, pixels)
    {
        return Some(path);
    }
    let files = (bases.iter()).flat_map(|base| files(base, name));
    files.into_iter().find(|path| path.is_file())
}

fn files(directory: &Path, name: &str) -> [PathBuf; 2] {
    ["png", "svg"].map(|extension| directory.join(format!("{name}.{extension}")))
}

/// The parts of `index.theme` that are needed.
#[derive(Debug, Default, PartialEq)]
struct Index {
    parents: Vec<String>,
    directories: Vec<Directory>,
}

#[derive(Debug, Default, PartialEq)]
struct Directory {
    path: String,
    size: u32,
    scale: u32,
    scalable: bool,
}

impl Index {
    fn parse(text: &str) -> Self {
        let mut index = Self::default();
        let mut in_theme = false;
        for line in text.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                in_theme = name == "Icon Theme";
                if !in_theme {
                    index.directories.push(Directory {
                        path: name.into(),
                        scale: 1,
                        ..Directory::default()
                    });
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            if in_theme {
                if key == "Inherits" {
                    let parents = value.split(',').map(|name| name.trim().to_owned());
                    index.parents = parents.collect();
                }
            } else if let Some(directory) = index.directories.last_mut() {
                match key {
                    "Size" => directory.size = value.parse().unwrap_or(0),
                    "Scale" => directory.scale = value.parse().unwrap_or(1),
                    "Type" => directory.scalable = value.eq_ignore_ascii_case("scalable"),
                    _ => {}
                }
            }
        }
        index
    }

    /// The file whose size is the best for this many pixels.
    fn find(&self, bases: &[PathBuf], theme: &str, name: &str, pixels: u32) -> Option<PathBuf> {
        let mut directories: Vec<&Directory> = self.directories.iter().collect();
        directories.sort_by_key(|directory| directory.badness(pixels));
        let paths = directories.into_iter().flat_map(|directory| {
            let place = |base: &PathBuf| base.join(theme).join(&directory.path);
            bases.iter().flat_map(move |base| files(&place(base), name))
        });
        paths.into_iter().find(|path| path.is_file())
    }
}

impl Directory {
    /// Too small is worse than too large.
    fn badness(&self, pixels: u32) -> (bool, u32) {
        let size = self.size.saturating_mul(self.scale);
        if self.scalable {
            (false, 0)
        } else {
            (size < pixels, size.abs_diff(pixels))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(width: i32, height: i32, stride: i32, channels: i32, data: &[u8]) -> RawImage {
        RawImage {
            width,
            height,
            stride,
            has_alpha: channels == 4,
            bits: 8,
            channels,
            data: data.into(),
        }
    }

    #[test]
    fn reads_raw_images() {
        // Two rows of one pixel, with a byte of padding between them.
        let image = decode_raw(raw(1, 2, 4, 3, &[1, 2, 3, 0, 4, 5, 6])).unwrap();
        assert_eq!(image.into_raw(), [1, 2, 3, 255, 4, 5, 6, 255]);
        let image = decode_raw(raw(1, 1, 4, 4, &[1, 2, 3, 4])).unwrap();
        assert_eq!(image.into_raw(), [1, 2, 3, 4]);
    }

    #[test]
    fn rejects_malformed_raw_images() {
        let data = [0; 64];
        for (width, height, stride, channels) in [
            (0, 1, 4, 4),
            (1, -1, 4, 4),
            (2, 1, 4, 4),
            (4, 5, 16, 4),
            (1, 1, -4, 4),
            (1, 1, 4, 2),
            (i32::MAX, i32::MAX, i32::MAX, 4),
            (1, 2, i32::MAX, 4),
        ] {
            let image = raw(width, height, stride, channels, &data);
            assert!(decode_raw(image).is_none(), "{width}x{height}, {stride}");
        }
        let deep = RawImage {
            bits: 16,
            ..raw(1, 1, 8, 4, &data)
        };
        assert!(decode_raw(deep).is_none());
    }

    #[test]
    fn large_pictures_are_shrunk() {
        let loader = Loader {
            size: 10,
            theme: String::new(),
        };
        let image = raw(100, 50, 300, 3, &[7; 15000]);
        assert_eq!(loader.raw(image).unwrap().pixels.dimensions(), (30, 15));
        assert_eq!(fit((30, 15), 10.0), (10.0, 5.0));
        assert_eq!(fit((1000, 1), 10.0), (10.0, 1.0));
        assert_eq!(fit((5, 5), 10.0), (10.0, 10.0));
    }

    #[test]
    fn draws_svg() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2">
            <rect width="4" height="2" fill="red"/></svg>"#;
        let image = draw_svg(svg, 20).unwrap();
        assert_eq!(image.dimensions(), (20, 10));
        assert_eq!(image.get_pixel(10, 5).0, [255, 0, 0, 255]);
        assert!(draw_svg(b"<svg", 20).is_err());
    }

    #[test]
    fn decodes_addresses() {
        assert_eq!(decode_percent("/a%20b/%C3%A5"), Path::new("/a b/å"));
        assert_eq!(decode_percent("/100%"), Path::new("/100%"));
        assert_eq!(decode_percent("/%zz%4"), Path::new("/%zz%4"));
    }

    #[test]
    fn finds_the_best_file_in_a_theme() {
        let name = format!("chick-notify-icons-{}", std::process::id());
        let base = std::env::temp_dir().join(name);
        let write = |path: &str, text: &str| {
            let path = base.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(
            "child/index.theme",
            "[Icon Theme]\nInherits=parent\nDirectories=16\n[16]\nSize=16\n",
        );
        write(
            "parent/index.theme",
            "[Icon Theme]\nInherits=child\n[16]\nSize=16\n[48]\nSize=48\n[64]\nSize=32\n\
             Scale=2\n[any]\nSize=16\nType=Scalable\n",
        );
        write("hicolor/index.theme", "[Icon Theme]\n[8]\nSize=8\n");
        for file in [
            "child/16/a.png",
            "parent/16/a.png",
            "parent/16/b.png",
            "parent/48/b.png",
            "parent/64/b.png",
            "parent/64/c.png",
            "parent/any/c.svg",
            "hicolor/8/d.png",
            "e.svg",
        ] {
            write(file, "");
        }
        let bases = [PathBuf::from("/nonexistent"), base.clone()];
        let found = |name, pixels| {
            let path = find(&bases, "child", name, pixels)?;
            Some(path.strip_prefix(&base).unwrap().display().to_string())
        };
        assert_eq!(found("a", 48).unwrap(), "child/16/a.png");
        assert_eq!(found("b", 40).unwrap(), "parent/48/b.png");
        assert_eq!(found("b", 50).unwrap(), "parent/64/b.png");
        assert_eq!(found("b", 100).unwrap(), "parent/64/b.png");
        assert_eq!(found("c", 60).unwrap(), "parent/any/c.svg");
        assert_eq!(found("d", 48).unwrap(), "hicolor/8/d.png");
        assert_eq!(found("e", 48).unwrap(), "e.svg");
        assert_eq!(found("f", 48), None);
        assert_eq!(found("../child/16/a", 48), None);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn odd_files_are_errors() {
        let loader = Loader {
            size: 48,
            theme: String::new(),
        };
        assert!(loader.named("/dev/zero").is_none());
        assert!(loader.named("/nonexistent.png").is_none());
        assert!(
            loader
                .named(concat!("file://", env!("CARGO_MANIFEST_DIR")))
                .is_none()
        );
        let text = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        assert!(loader.named(text).is_none());
    }
}
