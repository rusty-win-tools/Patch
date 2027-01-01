<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Patch: Review and apply updates from package managers"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Patch</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Patch/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Patch/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Patch/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Patch/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>

Review and apply updates from package managers.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Patch/releases/latest/download/Patch-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Patch/releases/latest/download/Patch-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Patch/releases/latest/download/Patch-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Patch/releases/latest/download/Patch-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Patch** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Patch.exe`. Keep `rusty-patch-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Patch.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Patch-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Patch/releases/latest/download/SHA256SUMS.txt) from the same release.

## Using Patch

1. Open **Managers** to choose managers for this session. **Check updates** (F5) refreshes their versions and listings and clears the old plan. No external command runs on launch. Checks may contact configured package feeds. Patch never installs missing managers or changes script policy.
2. Review the manager statuses. **Unavailable** is not the same as up to date. WinGet uses the current user’s App Installer alias and the `winget` community source, not Store apps. Chocolatey uses `ChocolateyInstall\bin\choco.exe` or the standard ProgramData location and its enabled feeds. Scoop uses the PowerShell entry point under `SCOOP` or `%USERPROFILE%\scoop`. Complete any required source agreements or authentication in the manager first.
3. **Refresh sources and check** is separate and requires authorization. This requests a WinGet catalog refresh, re-queries Chocolatey feeds and, if selected, runs `scoop update`, which can update Scoop itself and its buckets.
4. Search **Updates** (Ctrl+F) by name, ID, manager, version or feed. **Exclude** saves that manager and exact ID locally, independent of manager pins. **Exclusions > Restore** allows it again. Held or annotated entries cannot be applied. Ambiguous IDs, truncated versions and unsupported table formats are skipped or reported, not guessed.
5. For one package select **Review**. For a batch use the checkboxes or **Add all matches** (across pages, up to 500 items), then **Review plan**. Inspect every target, including choices now hidden by filters. Close affected apps, review licenses, authorize the actions and choose **Apply updates**. Leaving the review does nothing.
6. Patch rechecks each target before running its manager. Changes or missing packages require a new plan. WinGet targets an exact ID and version. Chocolatey targets an ID/version with `--yes`, approving manager prompts and package scripts. Scoop targets a name, and its latest bucket version may change. Managers can download installers, run scripts, add dependencies, ask for permission, or require a restart. Patch does not elevate itself, force an update, accept WinGet agreements or provide rollback.
7. **Stop after current** leaves a running installer or source write alone. Closing waits for it to finish. Read-only checks time out after 120 seconds per command. Review **Activity** for results, exit codes and restart notices. A successful exit is not proof of the installed version; **Check updates** again to verify.

**Limits and privacy.** Listings are limited to 4 MiB and 5,000 recognized updates per manager. CLI formats, localization, pins, access and source freshness affect discovery. Package managers use their own network, cache, telemetry and trust settings. Patch stores appearance, Worksets, `exclusions.json` and the latest 500 task records (`updates.json`) under `%LOCALAPPDATA%\Rusty\Patch.WinUI`. Records include package names, IDs, versions, manager, UTC times, outcome and available exit code, not raw console output. **Export all JSON** writes this history to a new file; review it before sharing. The plan is not saved or resumed automatically.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Patch.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyPatch.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Patch.exe` in the build output. Keep `rusty-patch-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust with the MSVC toolchain, Visual Studio C++ build tools and the Windows SDK. Run `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`.

For a native WinUI build, run `.\release.ps1 -Architecture x64` or `.\release.ps1 -Architecture arm64` with the corresponding Rust target and MSVC libraries installed. Run tests on the target architecture when cross-compiling.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
