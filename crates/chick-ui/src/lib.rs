//! Wayland client toolkit: surfaces, input and drawing.
//!
//! A program implements [`App`] and passes a function that creates it to
//! [`run`]. Everything it can ask for goes through [`Ui`].
//!
//! ```no_run
//! use chick_common::theme::Theme;
//! use chick_ui::{Anchor, App, Canvas, Fonts, LayerOptions, Output, Rect, SurfaceId, TextStyle, Ui};
//!
//! struct Hello {
//!     theme: Theme,
//!     fonts: Fonts,
//! }
//!
//! impl App for Hello {
//!     // Called for the outputs present at the start, and for later ones.
//!     fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
//!         ui.layer_surface(LayerOptions {
//!             output: Some(output.id),
//!             anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
//!             size: (0, 36),
//!             exclusive_zone: 36,
//!             ..LayerOptions::new("hello")
//!         });
//!     }
//!
//!     fn draw(&mut self, _surface: SurfaceId, canvas: &mut Canvas) {
//!         let (width, height) = canvas.size();
//!         let all = Rect::new(0.0, 0.0, width, height);
//!         canvas.rect(all, self.theme.colors.background);
//!         let text = self.fonts.layout("Hello", &TextStyle::default());
//!         let y = (height - text.height()) / 2.0;
//!         canvas.text(&mut self.fonts, &text, 10.0, y, self.theme.colors.text);
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let theme = Theme::load()?;
//! chick_ui::run(|_ui| {
//!     let fonts = Fonts::new(&theme.font);
//!     Ok::<_, chick_ui::Error>(Hello { theme, fonts })
//! })?;
//! # Ok(())
//! # }
//! ```
//!
//! # Units
//! All sizes and positions are in logical pixels. The toolkit finds the scale
//! of each surface and draws at full resolution.
//!
//! # Other event sources
//! [`Ui::loop_handle`] takes timers, sockets and channels from [`calloop`].
//! Their callbacks get a [`State`], which holds the program and its [`Ui`]:
//!
//! ```no_run
//! use std::time::Duration;
//! use chick_ui::calloop::timer::{TimeoutAction, Timer};
//! # use chick_ui::{App, SurfaceId, Ui, Canvas};
//! # struct Clock { surface: SurfaceId }
//! # impl App for Clock { fn draw(&mut self, _: SurfaceId, _: &mut Canvas) {} }
//! # fn start(ui: &mut Ui<Clock>) -> Result<(), Box<dyn std::error::Error>> {
//! let second = Duration::from_secs(1);
//! ui.loop_handle().insert_source(Timer::from_duration(second), move |_, _, state| {
//!     state.ui.redraw(state.app.surface);
//!     TimeoutAction::ToDuration(second)
//! })?;
//! # Ok(())
//! # }
//! ```
//!
//! # Other protocols
//! A program can use protocols this crate does not know. Bind them with
//! [`Ui::globals`] and [`Ui::queue_handle`], giving a type of your own as user
//! data, and implement [`Dispatch2`] for that type:
//!
//! ```no_run
//! use chick_ui::protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::{
//!     Event, ExtIdleNotifierV1,
//! };
//! use chick_ui::{App, Canvas, Dispatch2, State, SurfaceId, Ui, client};
//!
//! struct Idle;
//! # struct Program;
//! # impl App for Program { fn draw(&mut self, _: SurfaceId, _: &mut Canvas) {} }
//!
//! impl Dispatch2<ExtIdleNotifierV1, State<Program>> for Idle {
//!     fn event(
//!         &self,
//!         _state: &mut State<Program>,
//!         _notifier: &ExtIdleNotifierV1,
//!         _event: Event,
//!         _: &client::Connection,
//!         _: &client::QueueHandle<State<Program>>,
//!     ) {
//!     }
//! }
//!
//! fn bind(ui: &Ui<Program>) -> Option<ExtIdleNotifierV1> {
//!     ui.globals().bind(ui.queue_handle(), 1..=1, Idle).ok()
//! }
//! ```

mod app;
mod canvas;
#[cfg(feature = "capture")]
pub mod capture;
mod handlers;
#[cfg(feature = "icons")]
pub mod icon;
mod input;
pub mod markup;
mod output;
pub mod resize;
mod rows;
mod scale;
mod surface;
mod text;
mod ui;

pub use app::{App, Error, State, run};
pub use canvas::{Canvas, Image, Rect};
pub use input::{Key, KeyboardEvent, PointerEvent, PointerKind, Scroll};
pub use output::{Output, OutputId};
pub use surface::{LayerOptions, Margin, SurfaceId};
pub use text::{Fonts, Span, Text, TextStyle};
pub use ui::Ui;

pub use smithay_client_toolkit::dispatch2::Dispatch2;
pub use smithay_client_toolkit::reexports::{calloop, client, protocols, protocols_wlr};
pub use smithay_client_toolkit::seat::keyboard::{Keysym, Modifiers};
pub use smithay_client_toolkit::seat::pointer::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, CursorIcon};
pub use smithay_client_toolkit::shell::wlr_layer::{Anchor, KeyboardInteractivity, Layer};
