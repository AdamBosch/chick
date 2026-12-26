//! Buffers that the compositor writes to and another program reads from.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};

use gbm::{BufferObject, BufferObjectFlags, Modifier};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create};
use smithay_client_toolkit::reexports::client::QueueHandle;
use smithay_client_toolkit::reexports::client::protocol::wl_buffer::WlBuffer;
use smithay_client_toolkit::reexports::client::protocol::wl_shm::WlShm;
use smithay_client_toolkit::reexports::protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::Flags;
use smithay_client_toolkit::reexports::protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;

use super::format::{Format, INVALID_MODIFIER, Memory, Negotiated};
use super::{Caster, NoEvents};

/// Part of a buffer. Most have only one.
pub struct Plane {
    pub file: OwnedFd,
    pub offset: u32,
    pub stride: u32,
    /// Of the whole file.
    pub size: u32,
}

/// Memory with its handles for both sides.
pub struct Memories {
    pub buffer: WlBuffer,
    pub planes: Vec<Plane>,
    pub gpu: bool,
}

impl Drop for Memories {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

pub struct Allocator {
    pub shm: WlShm,
    pub dmabuf: Option<ZwpLinuxDmabufV1>,
    pub gpu: Option<Gpu>,
    pub queue: QueueHandle<Caster>,
}

impl Allocator {
    pub fn allocate(&self, wanted: &Negotiated) -> io::Result<Memories> {
        match wanted.memory {
            Memory::Shared => self.shared(wanted),
            Memory::Gpu(modifier) => self.on_gpu(wanted, modifier),
            Memory::Undecided(_) => Err(io::Error::other("no modifier was chosen yet")),
        }
    }

    fn shared(&self, wanted: &Negotiated) -> io::Result<Memories> {
        let unsupported = || io::Error::other("this size or format is not possible");
        let (width, height) = wanted.size;
        // The protocol counts bytes in an i32.
        let size = u64::from(width) * u64::from(height) * 4;
        let size = i32::try_from(size).ok().filter(|&size| size > 0);
        let size = size.ok_or_else(unsupported)?;
        let format = wanted.format.to_shm().ok_or_else(unsupported)?;

        let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING;
        let file = memfd_create("chick-portal", flags)?;
        ftruncate(&file, size as u64)?;
        // So that nobody who maps it can be made to crash.
        fcntl_add_seals(&file, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;

        let pool = (self.shm).create_pool(file.as_fd(), size, &self.queue, NoEvents);
        // They fit, because their product does.
        let (width, height, stride) = (width as i32, height as i32, width as i32 * 4);
        let buffer = pool.create_buffer(0, width, height, stride, format, &self.queue, NoEvents);
        pool.destroy();
        Ok(Memories {
            buffer,
            planes: vec![Plane {
                file,
                offset: 0,
                stride: stride as u32,
                size: size as u32,
            }],
            gpu: false,
        })
    }

    fn on_gpu(&self, wanted: &Negotiated, modifier: u64) -> io::Result<Memories> {
        let missing = || io::Error::other("there is no GPU to use");
        let gpu = self.gpu.as_ref().ok_or_else(missing)?;
        let dmabuf = self.dmabuf.as_ref().ok_or_else(missing)?;
        let object = gpu.allocate(wanted.format, wanted.size, &[modifier])?;
        let params = dmabuf.create_params(&self.queue, NoEvents);
        let mut planes = Vec::new();
        for index in 0..object.plane_count() {
            let plane = object
                .fd_for_plane(index as i32)
                .map_err(io::Error::other)
                .map(|file| Plane {
                    size: rustix::fs::seek(&file, rustix::fs::SeekFrom::End(0))
                        .ok()
                        .and_then(|size| u32::try_from(size).ok())
                        .unwrap_or(0),
                    file,
                    offset: object.offset(index as i32),
                    stride: object.stride_for_plane(index as i32),
                });
            let plane = match plane {
                Ok(plane) => plane,
                Err(error) => {
                    params.destroy();
                    return Err(error);
                }
            };
            params.add(
                plane.file.as_fd(),
                index,
                plane.offset,
                plane.stride,
                (modifier >> 32) as u32,
                modifier as u32,
            );
            planes.push(plane);
        }
        let (width, height) = (wanted.size.0 as i32, wanted.size.1 as i32);
        let (fourcc, flags) = (wanted.format.fourcc, Flags::empty());
        let buffer = params.create_immed(width, height, fourcc, flags, &self.queue, NoEvents);
        params.destroy();
        Ok(Memories {
            buffer,
            planes,
            gpu: true,
        })
    }

    /// Finds out which of these modifiers works best, and how many planes it has.
    pub fn try_modifiers(
        &self,
        wanted: &Negotiated,
        modifiers: &[u64],
    ) -> io::Result<(u64, usize)> {
        let missing = || io::Error::other("there is no GPU to use");
        let gpu = self.gpu.as_ref().ok_or_else(missing)?;
        let object = gpu.allocate(wanted.format, wanted.size, modifiers)?;
        // Without an explicit modifier, the answer must not name one.
        let modifier = if modifiers == [INVALID_MODIFIER] {
            INVALID_MODIFIER
        } else {
            object.modifier().into()
        };
        Ok((modifier, object.plane_count() as usize))
    }
}

pub struct Gpu(gbm::Device<File>);

impl Gpu {
    /// Opens the GPU that the compositor names by its device number.
    pub fn open(device: u64) -> io::Result<Self> {
        // It may name the device that also controls the monitors, which needs more
        // rights than the one for drawing.
        let (major, minor) = (rustix::fs::major(device), rustix::fs::minor(device));
        let nodes = std::fs::read_dir(format!("/sys/dev/char/{major}:{minor}/device/drm"))?;
        let node = nodes
            .filter_map(|node| node.ok()?.file_name().into_string().ok())
            .find(|name| name.starts_with("renderD"))
            .ok_or_else(|| io::Error::other("the GPU has no device for drawing"))?;
        let path = format!("/dev/dri/{node}");
        let file = File::options().read(true).write(true).open(path)?;
        gbm::Device::new(file).map(Self)
    }

    fn allocate(
        &self,
        format: Format,
        (width, height): (u32, u32),
        modifiers: &[u64],
    ) -> io::Result<BufferObject<()>> {
        let format = gbm::Format::try_from(format.fourcc).map_err(io::Error::other)?;
        let usage = BufferObjectFlags::RENDERING;
        let known: Vec<u64> = (modifiers.iter().copied())
            .filter(|&modifier| modifier != INVALID_MODIFIER)
            .collect();
        if known.is_empty() {
            return (self.0).create_buffer_object(width, height, format, usage);
        }
        let known = known.into_iter().map(Modifier::from);
        (self.0).create_buffer_object_with_modifiers2(width, height, format, known, usage)
    }
}
