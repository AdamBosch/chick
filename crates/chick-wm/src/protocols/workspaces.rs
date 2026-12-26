//! Tells bars about the workspaces, through `ext-workspace-v1`.

use std::num::NonZeroU32;

use chick_ipc::{Action, WorkspaceTarget};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::ext::workspace::v1::server::ext_workspace_group_handle_v1::{
    self as group, ExtWorkspaceGroupHandleV1, GroupCapabilities,
};
use smithay::reexports::wayland_protocols::ext::workspace::v1::server::ext_workspace_handle_v1::{
    self as workspace, ExtWorkspaceHandleV1, WorkspaceCapabilities,
};
use smithay::reexports::wayland_protocols::ext::workspace::v1::server::ext_workspace_manager_v1::{
    self as manager, ExtWorkspaceManagerV1,
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};

use crate::layout::Status;
use crate::state::State;

pub struct WorkspaceState {
    bars: Vec<Bar>,
    /// What all bars know.
    sent: Vec<Status>,
    outputs: Vec<Output>,
}

/// A client that wants to know about workspaces.
struct Bar {
    client: Client,
    manager: ExtWorkspaceManagerV1,
    /// One for each output. The client can destroy some.
    groups: Vec<(Output, ExtWorkspaceGroupHandleV1)>,
    /// One for each workspace, in order. The client can destroy some.
    workspaces: Vec<ExtWorkspaceHandleV1>,
    /// The workspace to show once the client sends `commit`.
    wanted: Option<usize>,
}

/// Which workspace an object is about.
pub struct Handle {
    manager: ExtWorkspaceManagerV1,
    index: usize,
}

impl WorkspaceState {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, ExtWorkspaceManagerV1, _>(1, ());
        Self {
            bars: Vec::new(),
            sent: Vec::new(),
            outputs: Vec::new(),
        }
    }

    fn bar(&mut self, manager: &ExtWorkspaceManagerV1) -> Option<&mut Bar> {
        self.bars.iter_mut().find(|bar| bar.manager == *manager)
    }

    /// Tells bars what changed, if anything.
    pub fn update(&mut self, display: &DisplayHandle, outputs: &[Output], now: Vec<Status>) {
        if self.sent == now && self.outputs == outputs {
            return;
        }
        for bar in &mut self.bars {
            bar.update(display, outputs, &self.sent, &now);
        }
        self.sent = now;
        self.outputs = outputs.to_vec();
    }

    /// A client can bind an output after the workspaces.
    pub fn output_bound(&self, output: &Output, bound: &WlOutput) {
        for bar in &self.bars {
            if let Some(group) = bar.group(Some(&output.name()))
                && bar.manager.client() == bound.client()
            {
                group.output_enter(bound);
                bar.manager.done();
            }
        }
    }
}

impl Bar {
    fn group(&self, output: Option<&str>) -> Option<&ExtWorkspaceGroupHandleV1> {
        let output = output?;
        let mut groups = self.groups.iter();
        let (_, group) = groups.find(|(other, _)| other.name() == output)?;
        group.is_alive().then_some(group)
    }

    /// `before` is what it knows, which is nothing at first.
    fn update(
        &mut self,
        display: &DisplayHandle,
        outputs: &[Output],
        before: &[Status],
        now: &[Status],
    ) {
        let version = self.manager.version();
        for output in outputs {
            if self.groups.iter().any(|(known, _)| known == output) {
                continue;
            }
            // This only fails if the client is gone.
            let group = self
                .client
                .create_resource::<ExtWorkspaceGroupHandleV1, _, State>(display, version, ());
            let Ok(group) = group else {
                return;
            };
            self.manager.workspace_group(&group);
            group.capabilities(GroupCapabilities::empty());
            let bound: Vec<WlOutput> = output.client_outputs(&self.client).collect();
            for output in &bound {
                group.output_enter(output);
            }
            self.groups.push((output.clone(), group));
        }

        for (index, status) in now.iter().enumerate() {
            let old = before.get(index).filter(|_| index < self.workspaces.len());
            if index >= self.workspaces.len() {
                let data = Handle {
                    manager: self.manager.clone(),
                    index,
                };
                let handle = self
                    .client
                    .create_resource::<ExtWorkspaceHandleV1, _, State>(display, version, data);
                let Ok(handle) = handle else {
                    return;
                };
                self.manager.workspace(&handle);
                let name = (index + 1).to_string();
                handle.id(name.clone());
                handle.name(name);
                handle.coordinates((index as u32).to_ne_bytes().to_vec());
                handle.capabilities(WorkspaceCapabilities::Activate);
                self.workspaces.push(handle);
            }
            let handle = &self.workspaces[index];
            if !handle.is_alive() || old == Some(status) {
                continue;
            }
            handle.state(flags(status));
            let was_on = old.and_then(|old| old.output.as_deref());
            if was_on != status.output.as_deref() {
                if let Some(group) = self.group(was_on) {
                    group.workspace_leave(handle);
                }
                if let Some(group) = self.group(status.output.as_deref()) {
                    group.workspace_enter(handle);
                }
            }
        }

        // The config can have fewer after a reload.
        for index in now.len()..self.workspaces.len() {
            let handle = &self.workspaces[index];
            if handle.is_alive() {
                let was_on = before.get(index).and_then(|old| old.output.as_deref());
                if let Some(group) = self.group(was_on) {
                    group.workspace_leave(handle);
                }
                handle.removed();
            }
        }
        self.workspaces.truncate(now.len());

        self.groups.retain(|(output, group)| {
            let stays = outputs.contains(output);
            if !stays && group.is_alive() {
                group.removed();
            }
            stays
        });
        self.manager.done();
    }
}

/// Empty workspaces are left out, apart from the one that is shown.
fn flags(status: &Status) -> workspace::State {
    match status {
        Status { active: true, .. } => workspace::State::Active,
        Status { empty: true, .. } => workspace::State::Hidden,
        _ => workspace::State::empty(),
    }
}

impl GlobalDispatch<ExtWorkspaceManagerV1, ()> for State {
    fn bind(
        state: &mut Self,
        display: &DisplayHandle,
        client: &Client,
        manager: New<ExtWorkspaceManagerV1>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(manager, ());
        let all = &mut state.protocols.workspaces;
        let mut bar = Bar {
            client: client.clone(),
            manager,
            groups: Vec::new(),
            workspaces: Vec::new(),
            wanted: None,
        };
        // The same as the others know, so that all get the next change.
        bar.update(display, &all.outputs, &[], &all.sent);
        all.bars.push(bar);
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        manager: &ExtWorkspaceManagerV1,
        request: manager::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let all = &mut state.protocols.workspaces;
        match request {
            manager::Request::Commit => {
                let wanted = all.bar(manager).and_then(|bar| bar.wanted.take());
                let number = wanted.and_then(|index| NonZeroU32::new(index as u32 + 1));
                if let Some(number) = number {
                    let action = Action::Workspace(WorkspaceTarget::Number(number));
                    if let Err(error) = state.run(action) {
                        tracing::debug!("a bar cannot switch the workspace: {error}");
                    }
                }
            }
            manager::Request::Stop => {
                all.bars.retain(|bar| bar.manager != *manager);
                manager.finished();
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, manager: &ExtWorkspaceManagerV1, _: &()) {
        let bars = &mut state.protocols.workspaces.bars;
        bars.retain(|bar| bar.manager != *manager);
    }
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtWorkspaceGroupHandleV1,
        _: group::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        // Workspaces cannot be created, as the capabilities say.
    }
}

impl Dispatch<ExtWorkspaceHandleV1, Handle> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ExtWorkspaceHandleV1,
        request: workspace::Request,
        handle: &Handle,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        // The capabilities say that the others do nothing.
        if let workspace::Request::Activate = request
            && let Some(bar) = state.protocols.workspaces.bar(&handle.manager)
        {
            bar.wanted = Some(handle.index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_empty_workspaces_in_the_background_are_hidden() {
        let flags = |active, empty| {
            super::flags(&Status {
                active,
                empty,
                output: None,
            })
        };
        assert_eq!(flags(true, true), workspace::State::Active);
        assert_eq!(flags(true, false), workspace::State::Active);
        assert_eq!(flags(false, true), workspace::State::Hidden);
        assert_eq!(flags(false, false), workspace::State::empty());
    }
}
