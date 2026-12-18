# Product

Tuty is a standalone application for developers who spend most of their time in terminals. AGTerm inspires the [interaction and scripting model](automation.md). Zed is the reference for the [visual language](design.md).

## Daily workflows

### Run several projects

Open one workspace per project. Keep an agent and a shell side by side in one tab and logs in another. See which project needs attention in the sidebar. Switch projects and return to the same tab and focused pane.

### Review work in context

Open Git over the current workspace while the agent continues running. Inspect a changed line and jump to it in Editor. Move Editor into a split to compare the code with terminal output. Hide the overlay to resume typing in the terminal.

### Resume after a GUI restart

Quit the application during a build. Launch it again and find the same process, current screen and available scrollback. After a machine reboot, restore the layout and directories and clearly distinguish fresh shells from previous sessions.

### Automate a workspace

Use a script to create a layout, launch commands, watch session events and display agent progress. Target the same session even if the user moves its view.

## Release boundaries

The first daily-use milestone covers persistent local terminals, workspace management and automation. The complete v1 adds native Editor and Git extensions and macOS packaging.

Keep the editor focused on reading, navigating and making small changes. Leave advanced IDE features, complex Git conflict resolution, alternative extension runtimes, a second terminal engine and Linux delivery for later. Avoid unnecessary macOS dependencies in shared logic.

See the [roadmap](roadmap.md) for acceptance checks.
