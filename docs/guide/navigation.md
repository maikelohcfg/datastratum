# Navigate the workbench

Use **Home** to start a task and **Explorer** to move between connections. An open tab keeps its own target. Check the database and environment on the tab before you run a query or save an edit.

[Switch tabs, find commands and open help](https://www.youtube.com/watch?v=tFJ_4yRGsao) (YouTube, 3:00)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/home-dark.png">
  <img src="../images/home-light.png" width="1280" alt="Home with server engines, local file choices and the temporary sample database.">
</picture>

## Find data in a crowded window

- **Find data** searches names already loaded in Explorer. Expand another database first if its tables are missing. Combine a connection name and part of a table name to narrow the results.
- **Switch tabs** searches open documents. Use the arrow keys and **Enter** to choose one. **Escape** returns to the previous control.
- **Find a command** searches actions such as `new query`. The **Tools** menu shows tasks available from this window.
- **SQL** lists editors. **Activity** shows export jobs and transfer receipts. A job can continue after you close its original tab.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/find-data-dark.png">
  <img src="../images/find-data-light.png" width="1280" alt="Find data matching the loaded orders and order_items tables in the sample shop.">
</picture>

Drag the right edge of Explorer or focus **Explorer width** and use the arrow keys. On a small display, fold the side panel to see more columns. For [wide collections](documents-and-keys.md#browse-a-mongodb-collection), use **Jump to column**. For [long keys](documents-and-keys.md#browse-redis-and-valkey-keys), use **Wrap names** or **Group prefixes**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/switch-tabs-dark.png">
  <img src="../images/switch-tabs-light.png" width="1280" alt="Switch tabs with multiple query tabs from the same connected database.">
</picture>

## Get help without leaving your work

[Get help for the current view with F1](https://www.youtube.com/shorts/CtdaUiPHCQc) (YouTube, 0:36)

Press **F1** in the workbench or choose **Help** on the rail. The guide starts with steps for the current view. Change **Help topic** to look up another task, or choose **Troubleshooting and recovery**. **Escape** closes help and leaves the underlying task open.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/help-dark.png">
  <img src="../images/help-light.png" width="1280" alt="Workbench guide with a topic selector, local instructions and Open guide in browser.">
</picture>

The short instructions work offline. **Open guide in browser** passes the displayed public address to your browser. This is optional. If the browser cannot open, copy the link. The website has search, a light and dark theme, and enlarged screenshots. Select a screenshot to enlarge it and press **Escape** to return.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/commands-dark.png">
  <img src="../images/commands-light.png" width="1280" alt="Command palette showing the result of searching for new query.">
</picture>

## Choose a theme

Select **Theme** on the left. Choose **Light**, **Dark** or **Use system appearance** and check the preview as the colors change. Choose **Done**. This preference stays on the current device. The guide website has its own theme control.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/appearance-dark.png">
  <img src="../images/appearance-light.png" width="1280" alt="Appearance dialog following the system theme, with Light and Dark choices.">
</picture>

## Use the keyboard

Press **Tab** to reach **Skip to workspace**. **Shift+F10** opens a focused item's context menu where available. In a grid, try the arrow keys, **Enter** to inspect or **F2** on an editable value. Check the action label before confirming. **Save cell** can write immediately.

Open **Shortcuts** to inspect or change available bindings for this device. If the function keys control hardware, use **Fn** with the key or choose the visible action.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/shortcuts-dark.png">
  <img src="../images/shortcuts-light.png" width="1280" alt="Keyboard shortcuts window showing actions and their current bindings.">
</picture>

## Check job progress

Open **Activity**. Select an export to see its destination, progress and file outcome. For a transfer, open the receipts and check the source, target and last completed step. [Table exports](table-data.md#export-a-table), [SQL exports](sql-editor.md#export-sql-results) and [transfers](data-movement.md) have different recovery options. For a workspace schedule use [Jobs and schedules](workspaces.md#run-and-inspect-a-workspace-schedule).

## Finish work safely

Check each editor for an open transaction. Apply or discard pending work deliberately. **Keep editing** returns to the window when closing would lose a draft. Disconnecting a server also closes its database sessions. See [work with several connections](connections.md#work-with-several-connections) for tabs, windows and reconnecting.
