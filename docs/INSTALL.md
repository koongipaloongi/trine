# Installing Trine

Every [release](https://github.com/koongipaloongi/trine/releases) has prebuilt Trine for:

| platform | file |
|---|---|
| Linux x86-64 (glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Fedora 36 and later) | `trine-x86_64-unknown-linux-gnu.tar.gz` |
| Linux arm64 (the same) | `trine-aarch64-unknown-linux-gnu.tar.gz` |
| macOS on Apple silicon | `trine-aarch64-apple-darwin.tar.gz` |
| macOS on Intel | `trine-x86_64-apple-darwin.tar.gz` |
| Windows x64 (also runs on Windows on Arm) | `trine-x86_64-pc-windows-msvc.zip` |

Trine is one program. It runs programs without anything else installed; native builds
(`trine build`) also need a C compiler (Clang or GCC), which `trine toolchain` looks for.

## Linux and macOS

```sh
curl -fsSL https://raw.githubusercontent.com/koongipaloongi/trine/main/install.sh | sh
```

This downloads the build for your machine from the latest release, checks it against the
release's `SHA256SUMS`, and puts it in `~/.trine/bin/trine`. It changes nothing else: it prints
the line to add to your shell's startup file so `trine` is on your PATH.

- A particular release: `curl -fsSL .../install.sh | TRINE_VERSION=v1.0.0 sh`
- Somewhere else: `TRINE_INSTALL=/opt/trine` (the program goes in its `bin/`)
- Reading it first: download [install.sh](../install.sh), read it, then `sh install.sh`.

Updating is running it again. Uninstalling is `rm -rf ~/.trine` (and the PATH line).

## Windows

### Download it

1. From the [latest release](https://github.com/koongipaloongi/trine/releases/latest), download
   `trine-x86_64-pc-windows-msvc.zip` and `SHA256SUMS`.
2. In PowerShell, in the folder they are in, check the download. This must say `True`:

   ```powershell
   (Get-FileHash trine-x86_64-pc-windows-msvc.zip).Hash -in ((Get-Content SHA256SUMS) -split '\s+')
   ```

3. Unpack it and put `trine.exe` in its own folder:

   ```powershell
   Expand-Archive trine-x86_64-pc-windows-msvc.zip .
   New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\trine\bin" | Out-Null
   Copy-Item trine-x86_64-pc-windows-msvc\trine.exe "$env:LOCALAPPDATA\trine\bin"
   ```

4. Add `%LOCALAPPDATA%\trine\bin` to your user PATH (Settings > System > About > Advanced system
   settings > Environment Variables) and open a new terminal.

### Or with one command

In a PowerShell window:

```powershell
irm https://raw.githubusercontent.com/koongipaloongi/trine/main/install.ps1 | iex
```

[install.ps1](../install.ps1) does the steps above: it downloads the latest release, checks it
against `SHA256SUMS`, installs it to `%LOCALAPPDATA%\trine\bin\trine.exe` and adds that folder to
your user PATH. The same settings work: `$env:TRINE_VERSION`, `$env:TRINE_INSTALL`, and
`$env:TRINE_NO_PATH = "1"` to leave the PATH alone.

Antivirus programs distrust any command that downloads a script and runs it, because malware does
that too. If yours blocks this one, leave it on and download Trine by hand instead. More in
[the FAQ](FAQ.md#why-does-windows-antivirus-warn-about-it).

### Native builds, and uninstalling

Native builds on Windows need Clang: `winget install LLVM.LLVM`, or "C++ Clang tools for
Windows" in the Visual Studio Installer.

Uninstall: delete `%LOCALAPPDATA%\trine` and remove its `bin` from your user PATH.

## By hand

Download the archive for your platform and `SHA256SUMS` from the release, check it
(`sha256sum -c SHA256SUMS --ignore-missing`, or `Get-FileHash` on Windows), unpack it and put
`trine` (or `trine.exe`) anywhere on your PATH.

**Checking where a build came from.** Each archive has a signed build attestation, made by the
release workflow on GitHub's machines from the tagged source. With the GitHub CLI:

```sh
gh attestation verify trine-x86_64-unknown-linux-gnu.tar.gz --repo koongipaloongi/trine
```

This proves the file was built by this repository's release workflow at that tag, not just that
it matches a checksum published next to it.

## Homebrew and winget

```sh
brew install koongipaloongi/trine/trine      # macOS and Linux, from the tap koongipaloongi/homebrew-trine
```

```powershell
winget install koongipaloongi.Trine          # Windows, once accepted into winget's catalog
```

Each release carries a Homebrew formula (`trine.rb`) and winget manifests
(`koongipaloongi.Trine*.yaml`), generated from its checksums by `tools/package_manifests.py`.
Publishing them (maintainers):

- **Homebrew:** replace `Formula/trine.rb` in
  [koongipaloongi/homebrew-trine](https://github.com/koongipaloongi/homebrew-trine) with the
  release's `trine.rb`; that repository's workflow installs and tests it on macOS and Linux.
- **winget:** put the three manifests in `manifests/k/koongipaloongi/Trine/<version>/` in a fork
  of [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) and open a pull request
  (or `wingetcreate submit`). Their bot validates and installs it; a reviewer merges it.

Both pin each archive's checksum, so a published release's files must not change: the release
workflow refuses to replace them unless it is run with **replace** ticked, and then the tap and
winget need the new files too.

## Claude plugin

To have Claude write Trine well, add the Trine plugin. It has one skill: the language card, how
to check and test with `trine`, and the reference pages.

In Claude (claude.ai and the apps), add it from [its page in Anthropic's directory](https://claude.ai/customize/plugins/id/44b0759a-57c9-45c9-a83d-d25b638b2a60%40anthropic-plugin-directory).
In Claude Code, install it from this repository:

```sh
claude plugin marketplace add koongipaloongi/trine
claude plugin install trine-lang@trine-lang
```

Update it with `claude plugin update trine-lang@trine-lang`. What it contains and does:
[plugin/README.md](../plugin/README.md); it's generated from these docs by `tools/plugin.py`.

## From source

With [Rust](https://rustup.rs) installed:

```sh
git clone https://github.com/koongipaloongi/trine
cd trine
cargo build --release      # the program is target/release/trine
cargo install --path .     # or: put it in ~/.cargo/bin
```

Trine has no dependencies beyond Rust's standard library. Other platforms Rust supports
generally work too (native builds need a C compiler for them).

## How releases are made

Publishing a GitHub release runs `.github/workflows/release.yml`: it builds the tag on each
platform above (Linux on Ubuntu 22.04 for the older glibc; Windows with the C runtime linked in,
so no Visual C++ redistributable is needed), smoke-tests each build, packs it with the licenses,
README and changelog, records a signed attestation, attaches the archives, `SHA256SUMS`, the
Homebrew formula and the winget manifests to the release, and then installs the published
release with `install.sh` and `install.ps1` (Windows PowerShell 5.1 and PowerShell 7) on every
platform, including a download whose checksum doesn't match, which must be refused.
