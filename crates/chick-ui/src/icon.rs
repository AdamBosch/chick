//! Finds and decodes icons. Everything here comes from other programs, so all
//! sizes are checked, and what does not work is only logged.

use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use chick_common::{paths, theme::Color};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage};
use resvg::{tiny_skia, usvg};

use crate::Image;
use crate::resize::{View, resize};

/// The largest scale to have enough pixels for.
const LARGEST_SCALE: u32 = 3;
const LARGEST_FILE: u64 = 32 << 20;
const LARGEST_SIDE: u32 = 8192;
/// How long to remember which themes and directories exist. A launcher looks for many
/// icons at once, but a daemon should notice new ones.
const REMEMBER: Duration = Duration::from_secs(5);
const MOST_MEMORY: u64 = 256 << 20;

/// A decoded icon, not much larger than it will be shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub pixels: RgbaImage,
    /// It has only a shape, and should be drawn in the colour of the text.
    pub symbolic: bool,
}

impl Picture {
    /// Resizes it to exactly the pixels it will cover. `size` is in logical
    /// pixels, `scale` is that of the canvas, and `text` is for symbolic icons.
    pub fn to_image(&self, size: (f32, f32), scale: f32, text: Color) -> Option<Image> {
        let physical = |length: f32| ((length * scale).round() as u32).max(1);
        let (width, height) = (physical(size.0), physical(size.1));
        let mut pixels = if self.pixels.dimensions() == (width, height) {
            self.pixels.clone()
        } else {
            resized(&self.pixels, (width, height))
        };
        if self.symbolic {
            for pixel in pixels.pixels_mut() {
                pixel.0 = [text.r, text.g, text.b, pixel[3]];
            }
        }
        Image::from_rgba(width, height, pixels.into_raw())
    }
}

/// How the user wants icons.
#[derive(Debug, Clone, PartialEq)]
pub struct Loader {
    /// In logical pixels. 0 is for none.
    pub size: u32,
    pub theme: String,
}

impl Loader {
    /// A path, a `file://` address or a name in the icon theme.
    pub fn named(&self, name: &str) -> Option<Picture> {
        self.search(name, None)
    }

    /// Like [`named`](Self::named), but looks first in a directory that has
    /// icons, or icon themes, of a program.
    pub fn named_in(&self, directory: &Path, name: &str) -> Option<Picture> {
        self.search(name, Some(directory))
    }

    fn search(&self, name: &str, directory: Option<&Path>) -> Option<Picture> {
        if self.size == 0 || name.is_empty() {
            return None;
        }
        let path = match name.strip_prefix("file://") {
            Some(path) => Some(decode_percent(path)),
            None if name.starts_with('/') => Some(name.into()),
            None => find_in(
                directory,
                base_directories(),
                &self.theme,
                name,
                self.pixels(),
            ),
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

    /// For images from elsewhere: makes them no larger than needed.
    pub fn shrink(&self, pixels: RgbaImage) -> RgbaImage {
        let largest = self.pixels();
        if pixels.width() <= largest && pixels.height() <= largest {
            return pixels;
        }
        let size = fit(pixels.dimensions(), largest as f32);
        resized(&pixels, (size.0 as u32, size.1 as u32))
    }
}

/// `width` and `height` may not be zero.
fn resized(image: &RgbaImage, (width, height): (u32, u32)) -> RgbaImage {
    if image.is_empty() {
        return RgbaImage::new(width, height);
    }
    let view = View {
        pixels: image.as_raw(),
        channels: 4,
        width: image.width() as usize,
        columns: 0..image.width() as usize,
        rows: 0..image.height() as usize,
    };
    let pixels = resize(&view, (width as usize, height as usize));
    RgbaImage::from_raw(width, height, pixels).unwrap_or_default()
}

/// Fits a picture into a square, keeping its shape. At least 1 on each side.
pub fn fit((width, height): (u32, u32), side: f32) -> (f32, f32) {
    let longer = width.max(height).max(1) as f32;
    let fit = |length: u32| (side * length as f32 / longer).round().max(1.0);
    (fit(width), fit(height))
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
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let home = home.filter(|home| home.is_absolute());
    let mut bases: Vec<PathBuf> = home.map(|home| home.join(".icons")).into_iter().collect();
    let shared = paths::data_dirs();
    bases.extend(shared.iter().map(|path| path.join("icons")));
    // Without a theme, for old programs.
    bases.extend(shared.iter().map(|path| path.join("pixmaps")));
    bases
}

/// Like [`find`], but the files in `directory` come first.
fn find_in(
    directory: Option<&Path>,
    mut bases: Vec<PathBuf>,
    theme: &str,
    name: &str,
    pixels: u32,
) -> Option<PathBuf> {
    if let Some(directory) = directory.filter(|_| !name.contains('/')) {
        let mut files = files(directory, name).into_iter();
        if let Some(path) = files.find(|path| path.is_file()) {
            return Some(path);
        }
        // Its themes have no `index.theme`, but those installed do.
        bases.insert(0, directory.into());
    }
    static KNOWN: Mutex<Option<(Instant, Themes)>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    known.take_if(|(since, themes)| since.elapsed() > REMEMBER || themes.bases != bases);
    let (_, themes) = known.get_or_insert_with(|| (Instant::now(), Themes::new(bases)));
    themes.find(theme, name, pixels)
}

/// The icon themes that were looked at.
struct Themes {
    bases: Vec<PathBuf>,
    /// `None` for those that are not installed.
    known: HashMap<String, Option<Index>>,
}

impl Themes {
    fn new(bases: Vec<PathBuf>) -> Self {
        Self {
            bases,
            known: HashMap::new(),
        }
    }

    /// Looks for an icon in the theme, those it builds on, and outside of themes.
    fn find(&mut self, theme: &str, name: &str, pixels: u32) -> Option<PathBuf> {
        if name.contains('/') {
            return None;
        }
        let mut themes = vec![theme.to_owned()];
        let mut next = 0;
        loop {
            let theme = match themes.get(next) {
                Some(theme) => theme.clone(),
                None if themes.iter().any(|theme| theme == "hicolor") => break,
                None => "hicolor".into(),
            };
            if next == themes.len() {
                themes.push(theme.clone());
            }
            next += 1;
            if theme.contains('/') {
                continue;
            }
            let bases = &self.bases;
            let index =
                (self.known.entry(theme)).or_insert_with_key(|name| Index::load(bases, name));
            let Some(index) = index else {
                continue;
            };
            if let Some(path) = index.find(name, pixels) {
                return Some(path);
            }
            for parent in &index.parents {
                if !themes.contains(parent) {
                    themes.push(parent.clone());
                }
            }
        }
        let mut files = self.bases.iter().flat_map(|base| files(base, name));
        files.find(|path| path.is_file())
    }
}

fn files(directory: &Path, name: &str) -> [PathBuf; 2] {
    ["png", "svg"].map(|extension| directory.join(format!("{name}.{extension}")))
}

/// The parts of `index.theme` that are needed.
#[derive(Debug, Default, PartialEq)]
struct Index {
    /// The directories of the theme.
    bases: Vec<PathBuf>,
    parents: Vec<String>,
    directories: Vec<Directory>,
}

#[derive(Debug, Default, PartialEq)]
struct Directory {
    path: String,
    size: u32,
    scale: u32,
    scalable: bool,
    /// Where it is, once somebody looked. Most themes list many that do not exist.
    places: Option<Vec<PathBuf>>,
}

impl Index {
    fn load(bases: &[PathBuf], theme: &str) -> Option<Self> {
        let themes = bases.iter().map(|base| base.join(theme));
        let bases: Vec<_> = themes.filter(|path| path.is_dir()).collect();
        let mut texts = bases.iter().map(|base| base.join("index.theme"));
        let text = texts.find_map(|path| fs::read_to_string(path).ok())?;
        Some(Self {
            bases,
            ..Self::parse(&text)
        })
    }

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
    fn find(&mut self, name: &str, pixels: u32) -> Option<PathBuf> {
        let bases = &self.bases;
        let mut directories: Vec<_> = self.directories.iter_mut().collect();
        directories.sort_by_key(|directory| directory.badness(pixels));
        directories.into_iter().find_map(|directory| {
            let places = directory.places.get_or_insert_with(|| {
                let places = bases.iter().map(|base| base.join(&directory.path));
                places.filter(|path| path.is_dir()).collect()
            });
            let mut files = places.iter().flat_map(|place| files(place, name));
            files.find(|path| path.is_file())
        })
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

    #[test]
    fn large_pictures_are_shrunk() {
        let loader = Loader {
            size: 10,
            theme: String::new(),
        };
        let image = RgbaImage::new(100, 50);
        assert_eq!(loader.shrink(image).dimensions(), (30, 15));
        assert_eq!(resized(&RgbaImage::new(0, 3), (2, 2)).dimensions(), (2, 2));
        assert_eq!(fit((30, 15), 10.0), (10.0, 5.0));
        assert_eq!(fit((1000, 1), 10.0), (10.0, 1.0));
        assert_eq!(fit((5, 5), 10.0), (10.0, 10.0));
    }

    #[test]
    fn a_directory_of_a_program_comes_first() {
        let name = format!("chick-ui-own-icons-{}", std::process::id());
        let base = std::env::temp_dir().join(name);
        let (own, shared) = (base.join("own"), base.join("shared"));
        fs::create_dir_all(own.join("hicolor/16")).unwrap();
        fs::create_dir_all(shared.join("hicolor/16")).unwrap();
        let index = "[Icon Theme]\nDirectories=16\n[16]\nSize=16\n";
        fs::write(shared.join("hicolor/index.theme"), index).unwrap();
        let files = [
            own.join("a.png"),
            shared.join("hicolor/16/a.png"),
            own.join("hicolor/16/b.png"),
            shared.join("hicolor/16/b.png"),
            shared.join("hicolor/16/c.png"),
        ];
        files.iter().for_each(|file| fs::write(file, "").unwrap());
        let find = |name| find_in(Some(&own), vec![shared.clone()], "none", name, 16);
        let found = ["a", "b", "c", "../own/a"].map(find);
        fs::remove_dir_all(&base).unwrap();
        let [a, _, b, _, c] = files.map(Some);
        assert_eq!(found, [a, b, c, None]);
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
        let name = format!("chick-ui-icons-{}", std::process::id());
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
        let mut themes = Themes::new(bases.into());
        let mut found = |name, pixels| {
            let path = themes.find("child", name, pixels)?;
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
