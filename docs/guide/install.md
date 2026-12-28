# Install and update DataStratum

DataStratum is a desktop database client. You can try it with the built-in sample shop, without a server, password or DataStratum account. For this technical preview, start with disposable data.

[Install DataStratum on macOS, Windows or Linux](https://www.youtube.com/watch?v=f_M3proyiL8) (YouTube, 4:00)

## Choose a download

Open [GitHub releases](https://github.com/maikelohcfg/datastratum/releases) and select the release you want. Expand **Assets**. Match the installer and its `.sha256` file to your operating system and processor. The source archives are for building the app yourself.

| Computer | Installer | What to do after verification |
| --- | --- | --- |
| Mac with Apple silicon | `aarch64.dmg` | Open the disk image and drag DataStratum to Applications. |
| Mac with Intel processor | `x64.dmg` | Open the disk image and drag DataStratum to Applications. |
| Windows on x64 | `x64-setup.exe` | Open the installer and follow the prompts. |
| Ubuntu on x64 | `amd64.deb` | In the download folder run `sudo apt install ./FILE.deb` using the actual filename. |
| Fedora on x64 | `x86_64.rpm` | In the download folder run `sudo dnf install ./FILE.rpm` using the actual filename. |

Before opening an installer, [check the checksum and build attestation](../release-setup.md#what-users-see). Review the signing notes for that release. If the file differs or you cannot establish its origin, stop. For a managed computer, follow your organization's installation policy.

## Microsoft Store package on Windows

Launch the workbench from **Start → DataStratum**. For terminal commands, use the [GitHub installer and CLI instructions](../../apps/cli/README.md#using-the-microsoft-store-package). The Store package provides an alias for the MCP companion only.

Windows can keep new settings and history private to the package. Back up important work before uninstalling, since uninstalling can remove that data. If you switch between the Store and GitHub versions, check your saved connections and **Privacy** preferences again.

### Windows reports a missing Visual C++ DLL

If Windows reports that `VCRUNTIME140_1.dll`, `VCRUNTIME140.dll` or `MSVCP140.dll` is missing, keep DataStratum installed. For the Store edition, first check for updates in Microsoft Store. Store packages starting with 0.1.4 request the Microsoft desktop runtime during installation.

If the error persists or you use the GitHub installer, run [Microsoft’s x64 Visual C++ Redistributable](https://aka.ms/vc14/vc_redist.x64.exe). Choose **Install** or **Repair**, restart Windows if prompted, then reopen DataStratum. On a managed PC, ask your administrator to install the x64 runtime. Avoid downloading individual DLL files.

## Open the app for the first time

1. Start DataStratum. On builds that offer usage statistics, decide whether to share them, then choose **Continue**. Review [what is collected](../usage-statistics.md) or change your choice later in **Privacy**.
2. On **Home**, choose **Try a sample database → View orders**. You should see six orders. Follow [Find your first order](../getting-started.md) to try filtering and editing.
3. To use your own data, choose a [server engine](connections.md) or [local file](local-files.md). Keep the first session read-only if you only need to look around.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/first-launch-dark.png">
  <img src="../images/first-launch-light.png" width="1280" alt="Usage statistics choice at first launch, with the sharing switch and Continue button.">
</picture>

## Upgrade a GitHub installation

Check [versions and updates](versions.md) for changes that affect your work. Finish pending edits and transactions, check **Activity** for running jobs, then quit. Install the new package over the old one. Reopen the app and check your saved targets before connecting. Keep backups of your own database files separately from the app.

For a source build, follow [Run the desktop from source](../../README.md#run-the-desktop-from-source). For a terminal session, see the [command line guide](../../apps/cli/README.md).
