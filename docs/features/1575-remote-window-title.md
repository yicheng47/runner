# Remote computer names in window titles

Tracking issue [#1575](https://github.com/yicheng47/runner/issues/1575).

## Motivation

When local and remote windows both appear as `Runner` in the task switcher, it is hard to tell which computer a window controls.

## Scope

Use `home-server — Runner` for a window viewing a computer named `home-server` and `Runner` for a local window. In **All Hosts**, follow the active tab or mission. Keep each window independent and preserve the existing title bar layout.

## Implementation

Use the active remote workspace's display name to update the native window title when the name changes. Document the behavior in [Remote control](../guide/guides/remote-access.md) and its [Chinese translation](../guide/zh-CN/guides/remote-access.md).

## Verification

- Extend GPUI tests to read the window title across remote host changes, local returns, and two windows sharing one app.
- Adapt [REMOTE-WIN-01 and REMOTE-WIN-07](../tests/regression/remote.md#host-popup-and-remote-windows). Inspect the local and remote windows in Windows Alt+Tab and the taskbar. Switch between remote and local rows in **All Hosts** and verify that only the window being used changes its title.
