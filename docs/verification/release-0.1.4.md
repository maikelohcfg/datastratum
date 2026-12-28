# DataStratum 0.1.4 verification

The [GitHub preview](https://github.com/maikelohcfg/datastratum/releases/tag/v0.1.4) comes from [`fce131d7`](https://github.com/maikelohcfg/datastratum/commit/fce131d728831982d4c1ab177cb8adc438bbb770). The [release workflow](https://github.com/maikelohcfg/datastratum/actions/runs/52385293801) built all five installers. The 16 published assets matched the checked draft. We verified checksums, SPDX inventories and build attestations against the release commit.

| Installer | MiB | SHA-256 |
| --- | ---: | --- |
| `DataStratum-0.1.4-1.x86_64.rpm` | 70.9 | `bd1b27cd04f8f2d1c07331c5f603ec6f6e06f79c5abdda378cc699fdcfd42b7d` |
| `DataStratum_0.1.4_aarch64.dmg` | 59.1 | `161b00aaafaa8a5d99e503d50b4025e5d7d30df4d808bf6014450411383c1498` |
| `DataStratum_0.1.4_amd64.deb` | 70.9 | `911fbdc985b6c14352f5c37021b87c86b27bcac174246a6cf3d786276a66dc4a` |
| `DataStratum_0.1.4_x64-setup.exe` | 41.0 | `52976956429e18bfe4b0a41697f64121f92db72850252055fdf61e8bd8e48dd3` |
| `DataStratum_0.1.4_x64.dmg` | 64.5 | `293095fbc8846c7ad557e20961637174a565ff43f59dc602d9bc99291bbc2b69` |

## Windows startup

The 0.1.3 Store installation could fail on Windows 11 before the desktop opened. The original package had no desktop runtime dependency. Its `duckdb.dll` imports `MSVCP140.dll`, `VCRUNTIME140.dll` and `VCRUNTIME140_1.dll`. A runner with Visual Studio can supply those DLLs from the operating system, masking this error. An [isolated rehearsal](https://github.com/maikelohcfg/datastratum/actions/runs/52369238752) kept the 0.1.3 program files and confirmed that the corrected package loaded all three DLLs from the Microsoft framework.

The [Store workflow](https://github.com/maikelohcfg/datastratum/actions/runs/52401066236) built the x64 MSIX `1.1.4.0` from the attested GitHub installer. Its unsigned SHA-256 was `c4aad7424460b067589c22425e536e5291112ebecd3e069666841cecf3cce105`. We verified the manifest, all 15 block map entries and three icons. All 11 program and notice files matched the installer. The package requires `Microsoft.VCLibs.140.00.UWPDesktop` 14.0.33728.0 or newer. It retains standard virtualization, the MCP alias and only the `runFullTrust` capability.

On Windows Server 2025 x64, the workflow checked the unpacked desktop, CLI and MCP companion. It then signed a copy with a temporary test certificate, installed it, launched the registered application, verified WebView2 readiness and checked the three loaded DLL paths against the registered x64 framework. The unsigned upload stayed unchanged.

A clean Windows 11 install or upgrade from Microsoft Store remains to be verified, including automatic acquisition of the framework. The GitHub installer can still require the [separate x64 Redistributable](../guide/install.md#windows-reports-a-missing-visual-c-dll).

## Release checks

We ran 37 checks on the five installers and seven more using the release source in a temporary checkout with fixture adjustments. Source checks included native hash handling on Redis (7.4.12, 8.2.11) and Valkey (8.1.3, 9.2.1), PostgreSQL guard and scheduled backup tests, restart recovery, PostgreSQL to MySQL transfer recovery, revocation through the local MCP companion and a Go export plugin. The 55 DuckDB adapter tests ran separately. The three large DuckDB performance cases were excluded.

## Other platforms and guide

- Both disk images contain apps with ad hoc signatures. We ran them on macOS 27.3 on Apple silicon, one natively and the other through Rosetta 2. The checks covered the bundle, startup, CLI, MCP and an isolated PostgreSQL workspace. A physical Intel Mac and clean Gatekeeper behavior remain unverified.
- The DEB and RPM launched in emulated x64 Ubuntu and Fedora guests. The Ubuntu upgrade used the published 0.1.3 DEB. Tests covered saved work, DuckDB charts and files, database browsing and edits, migration recovery, a 100,000-row transfer and a million-row grid. Fixtures used PostgreSQL 16.16, MySQL 8.4.13, MariaDB 11.4.8, MongoDB 8.0.20, Redis 7.4.12 and Valkey 8.1.3.
- Several initial Linux checks stopped at fixture setup. The macOS chart driver lost focus during table selection and text entry. We adjusted the disposable test drivers for the first-launch privacy choice, guest paths, accessible control names and window focus. The reruns passed against the same installers, including the 52-step DuckDB walkthrough.
- The [user guide](https://github.com/maikelohcfg/datastratum/actions/runs/52401048025) published from the tag. The guide includes Windows runtime repair instructions. Checks on the published site covered 32 HTML files, 61 in-app help destinations and 182 screenshots. See [known limits](limits.md) for platform and engine coverage.

## Preview limits

The packaging team still needs to test Store delivery and upgrades on a clean Windows 11 PC. That check includes preserving saved settings and testing native credential prompts. GitHub downloads lack publisher signatures, and Mac downloads lack notarization. The desktop team still needs reference hardware for startup and memory measurements. The engine checks excluded a live x64 SQL Server, external assistants and live AI services. Use disposable data during the preview.
