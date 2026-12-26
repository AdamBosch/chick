//! Desktop portal backend. Replaces: xdg-desktop-portal-hyprland, xdg-desktop-portal-wlr.

mod cast;
mod color;
mod oneshot;
mod options;
mod picker;
mod screenshot;
mod service;

use std::error::Error;
use std::process::ExitCode;
use std::sync::mpsc;

use chick_common::logging;
use smithay_client_toolkit::reexports::client::globals::{
    GlobalList, GlobalListContents, registry_queue_init,
};
use smithay_client_toolkit::reexports::client::protocol::wl_registry::{self, WlRegistry};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, EventQueue, QueueHandle};

use crate::options::{MONITOR, WINDOW};

const USAGE: &str = "\
Lets programs share the screen and take screenshots, through xdg-desktop-portal.

Usage: chick-portal

It is usually started by D-Bus or systemd when a program needs it.

Options:
  -h, --help
  -V, --version";

/// Only watches whether the compositor is there.
struct Compositor;

impl Dispatch<WlRegistry, GlobalListContents> for Compositor {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// What can be captured, as bits.
fn source_types(globals: &GlobalList) -> Result<u32, &'static str> {
    let has = |name: &str| {
        (globals.contents()).with_list(|globals| globals.iter().any(|g| g.interface == name))
    };
    if !has("ext_image_copy_capture_manager_v1") {
        return Err("the compositor does not support ext-image-copy-capture-v1");
    }
    let mut types = 0;
    if has("ext_output_image_capture_source_manager_v1") {
        types |= MONITOR;
    }
    if has("ext_foreign_toplevel_image_capture_source_manager_v1")
        && has("ext_foreign_toplevel_list_v1")
    {
        types |= WINDOW;
    }
    if types == 0 {
        return Err("the compositor does not support ext-image-capture-source-v1");
    }
    Ok(types)
}

fn run() -> Result<(), Box<dyn Error>> {
    let connection = Connection::connect_to_env()
        .map_err(|error| format!("cannot connect to a Wayland compositor: {error}"))?;
    let (globals, mut queue): (_, EventQueue<Compositor>) = registry_queue_init(&connection)?;
    let types = source_types(&globals)?;
    if types & WINDOW == 0 {
        tracing::info!("the compositor cannot capture single windows");
    }
    let service = service::start(types)?;

    // Both threads only wait. The first that ends says why it is over.
    let (over, end) = mpsc::channel();
    let bus = over.clone();
    std::thread::Builder::new()
        .name("bus".into())
        .spawn(move || {
            service.watch();
            let _ = bus.send("lost the connection to the D-Bus".to_owned());
        })?;
    std::thread::Builder::new()
        .name("compositor".into())
        .spawn(move || {
            let error = loop {
                if let Err(error) = queue.blocking_dispatch(&mut Compositor) {
                    break error;
                }
            };
            let _ = over.send(format!("lost the connection to the compositor: {error}"));
        })?;
    Err(end.recv()?.into())
}

fn main() -> ExitCode {
    if let Some(arg) = std::env::args_os().nth(1) {
        match arg.to_str() {
            Some("-h" | "--help") => println!("{USAGE}"),
            Some("-V" | "--version") => println!("chick-portal {}", env!("CARGO_PKG_VERSION")),
            _ => {
                eprintln!("chick-portal: unexpected argument {arg:?}, see --help");
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }
    logging::init();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chick-portal: {error}");
            ExitCode::FAILURE
        }
    }
}
