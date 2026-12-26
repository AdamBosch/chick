//! Workspaces, through `ext-workspace-v1`.

use std::io;
use std::sync::Arc;

use chick_ui::client::backend::ObjectData;
use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::client::{Connection, QueueHandle, WEnum};
use chick_ui::protocols::ext::workspace::v1::client::ext_workspace_group_handle_v1::{
    self as group, ExtWorkspaceGroupHandleV1,
};
use chick_ui::protocols::ext::workspace::v1::client::ext_workspace_handle_v1::{
    self as workspace, ExtWorkspaceHandleV1,
};
use chick_ui::protocols::ext::workspace::v1::client::ext_workspace_manager_v1::{
    self as manager, EVT_WORKSPACE_GROUP_OPCODE, EVT_WORKSPACE_OPCODE, ExtWorkspaceManagerV1,
};
use chick_ui::{BTN_LEFT, Dispatch2, State, Ui, markup};

use super::{Item, Look, Module};
use crate::Bar;

const LONGEST_NAME: usize = 30;

pub struct Workspaces {
    /// `None` once the compositor is done with it.
    manager: Option<ExtWorkspaceManagerV1>,
    groups: Vec<Group>,
    workspaces: Vec<Workspace>,
    next_id: u32,
}

struct Group {
    handle: ExtWorkspaceGroupHandleV1,
    outputs: Vec<WlOutput>,
    workspaces: Vec<ExtWorkspaceHandleV1>,
}

struct Workspace {
    handle: ExtWorkspaceHandleV1,
    id: u32,
    name: String,
    coordinates: Vec<u32>,
    state: workspace::State,
}

impl Workspaces {
    pub fn start(ui: &Ui<Bar>) -> io::Result<Self> {
        let manager = ui.globals().bind(ui.queue_handle(), 1..=1, Events);
        let missing = |_| io::Error::other("the compositor does not support ext-workspace-v1");
        Ok(Self {
            manager: Some(manager.map_err(missing)?),
            groups: Vec::new(),
            workspaces: Vec::new(),
            next_id: 0,
        })
    }

    fn group(&mut self, handle: &ExtWorkspaceGroupHandleV1) -> Option<&mut Group> {
        self.groups.iter_mut().find(|group| group.handle == *handle)
    }

    fn workspace(&mut self, handle: &ExtWorkspaceHandleV1) -> Option<&mut Workspace> {
        (self.workspaces.iter_mut()).find(|workspace| workspace.handle == *handle)
    }
}

impl Module for Workspaces {
    fn view(&self, output: &WlOutput) -> Vec<Item> {
        let mut shown: Vec<&Workspace> = (self.groups.iter())
            .filter(|group| group.outputs.contains(output))
            .flat_map(|group| &group.workspaces)
            .filter_map(|handle| self.workspaces.iter().find(|w| w.handle == *handle))
            .filter(|workspace| !workspace.state.contains(workspace::State::Hidden))
            .collect();
        shown.sort_by(|a, b| (&a.coordinates, a.id).cmp(&(&b.coordinates, b.id)));
        let item = |workspace: &&Workspace| Item {
            id: workspace.id,
            ..Item::new(&workspace.name)
                .look(look(workspace.state))
                .clickable(true)
        };
        shown.iter().map(item).collect()
    }

    fn press(&mut self, item: u32, button: u32) {
        let workspace = self.workspaces.iter().find(|w| w.id == item);
        if let (BTN_LEFT, Some(workspace), Some(manager)) = (button, workspace, &self.manager) {
            workspace.handle.activate();
            manager.commit();
        }
    }
}

fn look(state: workspace::State) -> Look {
    if state.contains(workspace::State::Urgent) {
        Look::Urgent
    } else if state.contains(workspace::State::Active) {
        Look::Selected
    } else {
        Look::Normal
    }
}

/// Positions come as bytes, four for each dimension.
fn coordinates(bytes: &[u8]) -> Vec<u32> {
    let chunks = bytes.as_chunks::<4>().0.iter();
    let mut all: Vec<u32> = chunks.map(|&bytes| u32::from_ne_bytes(bytes)).collect();
    // Row by row, so the first dimension counts least.
    all.reverse();
    all
}

/// User data for the objects of the protocol.
struct Events;

impl Events {
    /// There is only one such module, so it is found by its type.
    fn change(state: &mut State<Bar>, change: impl FnOnce(&mut Workspaces)) {
        if let Some(workspaces) = state.app.find() {
            change(workspaces);
        }
    }
}

impl Dispatch2<ExtWorkspaceManagerV1, State<Bar>> for Events {
    fn event(
        &self,
        state: &mut State<Bar>,
        _: &ExtWorkspaceManagerV1,
        event: manager::Event,
        _: &Connection,
        _: &QueueHandle<State<Bar>>,
    ) {
        // Until `done`, only some of the changes may be there.
        let complete = matches!(event, manager::Event::Done | manager::Event::Finished);
        Self::change(state, |all| match event {
            manager::Event::WorkspaceGroup { workspace_group } => all.groups.push(Group {
                handle: workspace_group,
                outputs: Vec::new(),
                workspaces: Vec::new(),
            }),
            manager::Event::Workspace { workspace } => {
                all.workspaces.push(Workspace {
                    handle: workspace,
                    id: all.next_id,
                    name: String::new(),
                    coordinates: Vec::new(),
                    state: workspace::State::empty(),
                });
                all.next_id += 1;
            }
            manager::Event::Finished => all.manager = None,
            _ => {}
        });
        if complete {
            state.app.refresh(&mut state.ui);
        }
    }

    fn event_created_child(opcode: u16, queue: &QueueHandle<State<Bar>>) -> Arc<dyn ObjectData> {
        match opcode {
            EVT_WORKSPACE_GROUP_OPCODE => queue.make_data::<ExtWorkspaceGroupHandleV1, _>(Self),
            EVT_WORKSPACE_OPCODE => queue.make_data::<ExtWorkspaceHandleV1, _>(Self),
            _ => unreachable!("no other event creates objects"),
        }
    }
}

impl Dispatch2<ExtWorkspaceGroupHandleV1, State<Bar>> for Events {
    fn event(
        &self,
        state: &mut State<Bar>,
        handle: &ExtWorkspaceGroupHandleV1,
        event: group::Event,
        _: &Connection,
        _: &QueueHandle<State<Bar>>,
    ) {
        Self::change(state, |all| {
            if let group::Event::Removed = event {
                all.groups.retain(|group| group.handle != *handle);
                return handle.destroy();
            }
            let Some(group) = all.group(handle) else {
                return;
            };
            match event {
                group::Event::OutputEnter { output } => group.outputs.push(output),
                group::Event::OutputLeave { output } => group.outputs.retain(|o| *o != output),
                group::Event::WorkspaceEnter { workspace } => group.workspaces.push(workspace),
                group::Event::WorkspaceLeave { workspace } => {
                    group.workspaces.retain(|w| *w != workspace);
                }
                _ => {}
            }
        });
    }
}

impl Dispatch2<ExtWorkspaceHandleV1, State<Bar>> for Events {
    fn event(
        &self,
        state: &mut State<Bar>,
        handle: &ExtWorkspaceHandleV1,
        event: workspace::Event,
        _: &Connection,
        _: &QueueHandle<State<Bar>>,
    ) {
        Self::change(state, |all| {
            if let workspace::Event::Removed = event {
                all.workspaces.retain(|w| w.handle != *handle);
                return handle.destroy();
            }
            let Some(workspace) = all.workspace(handle) else {
                return;
            };
            match event {
                workspace::Event::Name { name } => {
                    workspace.name = markup::clean(&name, LONGEST_NAME);
                }
                workspace::Event::Coordinates { coordinates: bytes } => {
                    workspace.coordinates = coordinates(&bytes);
                }
                workspace::Event::State { state } => {
                    workspace.state = match state {
                        WEnum::Value(state) => state,
                        WEnum::Unknown(bits) => workspace::State::from_bits_truncate(bits),
                    };
                }
                _ => {}
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_by_row_first() {
        let bytes = |values: &[u32]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_ne_bytes())
                .collect()
        };
        assert_eq!(coordinates(&bytes(&[3])), [3]);
        let (right, below) = (bytes(&[2, 0]), bytes(&[0, 1]));
        assert!(coordinates(&right) < coordinates(&below));
        assert_eq!(coordinates(&[1, 2, 3]), [0u32; 0]);
    }

    #[test]
    fn urgent_wins() {
        let both = workspace::State::Active | workspace::State::Urgent;
        assert_eq!(look(both), Look::Urgent);
        assert_eq!(look(workspace::State::Active), Look::Selected);
        assert_eq!(look(workspace::State::empty()), Look::Normal);
    }
}
