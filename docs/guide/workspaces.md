# Workspaces, jobs and plugins

A portable workspace is a folder of saved queries, connection references and job definitions that you can keep in Git.

## Open a portable workspace

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/workspace-dark.png">
  <img src="../images/workspace-light.png" width="1280" alt="Ecommerce portable workspace showing its files and trust state.">
</picture>

Choose **File → Open workspace…** and select a folder containing `datastratum.yaml`. Select a listed file to inspect its contents. **Review workspace trust…** shows which files the decision covers and their combined fingerprint. Shared SQL or definition changes require a fresh review.

To open a saved query, resolve its connection reference to a saved PostgreSQL profile with the same environment. Choose **Save local mapping**, then **Connect saved profile**. Select the SQL file and choose **Open as SQL draft**. Run the query explicitly from the new tab. Trust and profile mappings are stored on this device. You can choose **Forget workspace trust** to return to inspection. [Example workspace](../../examples/workspaces/ecommerce-database/datastratum.yaml)

## Run and inspect a workspace schedule

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/jobs-dark.png">
  <img src="../images/jobs-light.png" width="1280" alt="Daily development backup in Jobs and schedules.">
</picture>

Open a portable workspace and choose **Jobs and schedules** beside the workspace name. Inspect a job's schedule, timezone, database reference and ordered steps. The example captures a schema, writes a PostgreSQL custom backup and checks its table of contents. After trusting the files, map its development reference to a saved profile, select a private output folder and enable it on this device. DataStratum checks the profile again at execution. Missed occurrences and the outcomes of individual steps appear in the local history. Keep the desktop open or minimized for scheduled execution. For a terminal invocation, the packaged `datastratum job` command uses explicit local trust and mapping. [Example](../../examples/workspaces/ecommerce-jobs/datastratum.yaml) · [CLI usage](../../apps/cli/README.md)

Closing the last window or quitting while a scheduled run is in progress asks first, and new scheduled runs wait until you answer. **Keep desktop open** leaves the runs running, **Cancel and wait** cancels them and quits when they have ended, and **Exit now** quits and leaves their outcomes unconfirmed until you verify them. If the window cannot show the question within a few seconds, for example because it could not start or has stopped responding, DataStratum asks with a system dialog instead: **Stop and quit**, or **Keep running**, which leaves the runs running and the window open. When no scheduled run is still in progress as the dialog opens, **Stop and quit** reads **Quit**. [Limits](../verification/limits.md)

## Export a query page with a local formatter

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/formatter-dark.png">
  <img src="../images/formatter-light.png" width="1280" alt="Export formatter package review before installation.">
</picture>

Build or obtain a `.dsplugin` for your operating system and CPU. Open **Tools → Export formatters**, select the package and inspect its publisher, permissions and executable fingerprint. Trust it only if you are willing to run its native code under your local account. From a completed PostgreSQL query result, select the formatter, review the retained page and choose an unused output path. The formatter receives the selected page. For larger jobs, the built-in exports write CSV or JSON from a query result, and CSV, JSON or Parquet from a PostgreSQL table's **Export…**. [Formatter SDK and independent Go example](../plugin-development/README.md)
