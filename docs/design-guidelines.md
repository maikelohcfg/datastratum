# Design guidelines

The desktop uses one visual system, called Cobalt: a navy activity rail, white or deep-blue work surfaces and blue actions. New screens should look and behave like the existing ones. If a change needs a new pattern, describe it in the issue before building it.

The source of truth is the stylesheet, not this page. Theme tokens live in [`workbench.css`](../apps/desktop/src/workbench.css) (light) and [`appearance.css`](../apps/desktop/src/appearance.css) (dark). Use the tokens instead of literal colors so both themes keep working.

## Palette

| Token | Light | Dark | Use |
| --- | --- | --- | --- |
| `--paper` | `#ffffff` | `#192538` | Editors, grids and dialogs |
| `--side` | `#f3f6fb` | `#142033` | Explorer and side panels |
| `--soft` | `#edf1f7` | `#233248` | Toolbars, headers and quiet fills |
| `--line` | `#d5deec` | `#40516b` | Borders and separators |
| `--ink` | `#17223a` | `#e4ecfa` | Primary text |
| `--sub` / `--muted` | `#3c4e69` / `#58667c` | `#c7d4e7` / `#a5b4c9` | Secondary text and disabled controls |
| `--action` | `#244eb6` | `#aac5ff` | Primary buttons, links and selected controls |
| `--active` / `--tint` | `#dfe9ff` / `#eaf0ff` | `#2a4063` / `#233857` | Selected rows and tree items |
| `--rule` | `#305cc2` | `#a4c2ff` | Keyboard focus outline |
| `--rail` | `#14244a` | `#101b2d` | Activity rail |

Status colors come in blue, green, amber, rose and violet sets (`--dark-*-surface`, `-text`, `-edge`, `-fill` in dark mode, with light fallbacks in each component stylesheet). Use amber for caution, rose for errors and destructive actions, green for a verified result. Never rely on color alone: every status also has a text label, and status markers differ in shape.

Body text is 14 px Inter when it is installed, otherwise the system sans-serif. SQL, values and identifiers use IBM Plex Mono when it is installed, otherwise the system monospace font. Keep text contrast at 4.5:1 or higher against its background in both themes.

## Layout

- The window is a 64 px activity rail, a resizable Explorer and a main area with tabs.
- Explorer lists saved connections, then the databases and objects of each open connection.
- Each tab belongs to one connection and one session. The tab shows the connection, the database and the environment label (for example **Development** or **Production**).
- Results, messages and plans sit below the editor in the same tab. Long work reports progress in place and can be cancelled.
- Review steps open as a sheet or a dedicated tab, never as a silent background action.
- Splitters are resizable with the keyboard. Every control is reachable with Tab and shows a visible focus outline.
- The layout must fit at 1100 px wide without horizontal scrolling of the shell.

## What the user must always be able to see

- Which connection, database and environment a tab uses.
- Which statement or selection will run.
- Whether a transaction is open and whether edits are committed.
- Whether an operation is running, finished, failed or has an unknown outcome.
- Whether an action changes data or structure, and whether it can be undone.
- Whether an AI or external client request is waiting for the operator's decision, and exactly what it would disclose or change.

## Wording

- Use sentence case for buttons, menu items and headings: **Run current statement**, **Verify on fresh session**.
- Start actions with a verb. Add an ellipsis (`…`) when the action opens a further step before anything happens: **Restore to another database…**.
- Use the engine's own names for its objects, types and errors. Show native error codes, such as SQLSTATE `42P18`, next to a plain explanation.
- Say what happened, not what probably happened. If a commit reply was lost, say the outcome is unknown and offer a fresh read.
- Name the consequence of a destructive action in the confirmation, for example the table and the number of rows.
- Keep messages short and specific. Avoid marketing language, jokes and exclamation marks.
- Write for someone who knows databases but not DataStratum's internals. Do not mention internal component names, crate names or revision numbers in the interface.

## Screenshots and examples

Use only the sample shop data or project fixtures in screenshots, tests and documentation. Never show real hosts, user names, keys or customer data. Keep images small (PNG or WebP, ideally under 300 KB).

See [brand](brand.md) for the logo, product name and icon generator.
