# Vigil Packaging Templates

Reproducible package manager templates and Debian packaging assets rendered
automatically by [.github/scripts/package_release.py](../.github/scripts/package_release.py)
during [.github/workflows/release.yml](../.github/workflows/release.yml).

## Directory Layout

| Path | Purpose |
|---|---|
| `winget/` | WinGet manifest templates (schema `1.9.0`, `VersyxDigital.Vigil`) for Windows x64 portable `vigil.exe` |
| `scoop/` | Scoop manifest template (`vigil.json`) with `checkver` and `autoupdate` wired to `SHA256SUMS.txt` |
| `homebrew/` | Homebrew formula template (`vigil.rb`) covering macOS (`arm64` / `x86_64`), Linux (`x86_64` / `aarch64`), and a `service` block |
| `deb/` | Debian/Ubuntu package templates (`control.tmpl`, `conffiles`, `vigil.default`, `postinst`, `prerm`, `postrm`) paired with [systemd/vigil.service](../systemd/vigil.service) |

## How Releases Render & Verify Packages

1. Each platform leg in `.github/workflows/release.yml` compiles and smoke-tests
   its native release binary (`vigil.exe` on Windows; `.tar.gz` archives on
   Linux and macOS; `xz`-compressed `.deb` packages on Linux `amd64` and `arm64`).
2. Linux `.deb` packages adapt [systemd/vigil.service](../systemd/vigil.service)
   into `/usr/lib/systemd/system/vigil.service` (`User=vigil`, `Group=vigil`,
   `Type=notify`, `WatchdogSec=30s`, `EnvironmentFile=-/etc/default/vigil`,
   `ExecStart=/usr/bin/vigil $VIGIL_ARGS`) so the installed daemon defaults
   safely to `localhost:4500`, uses `/var/lib/vigil` as its home directory, and
   preserves user edits to `/etc/default/vigil` across upgrades.
3. The `publish` job generates a unified `SHA256SUMS.txt` (UTF-8 without BOM,
   LF line endings, sorted alphabetically) covering all binaries, archives, and
   `.deb` packages, verifies it with `sha256sum -c`, and renders `vigil.json`,
   `vigil.rb`, and `vigil-v<version>-winget.zip` from those verified digests.
4. `vigil.exe` keeps its exact filename and `SHA256SUMS.txt` entry so Vigil's
   Windows self-updater (`src/updater.rs`) continues to discover, verify, and
   install updates seamlessly.

## Local Verification

Run the packaging unit test suite from the repository root (`python` on Windows,
`python3` on Linux/macOS):

```sh
python3 -B -m unittest discover -s .github/scripts -p "test_*.py" -v
```

To test WinGet schema compliance locally on Windows after rendering manifests
into an output directory:

```powershell
winget validate --manifest "<out-dir>\winget\manifests\v\VersyxDigital\Vigil\<version>"
```

To syntax-check a rendered Homebrew formula on macOS or Linux:

```sh
ruby -c "<out-dir>/vigil.rb"
```

## Installing & Submitting Manifests

Every GitHub Release attaches ready-to-use manifests alongside the binaries:

- **WinGet (`microsoft/winget-pkgs`)**: Unzip `vigil-v<version>-winget.zip` into
  a fork of `microsoft/winget-pkgs` (preserving
  `manifests/v/VersyxDigital/Vigil/<version>/`) or submit with
  `wingetcreate submit`.
- **Scoop**: Users can install directly from the release URL
  (`scoop install https://github.com/versyxdigital/vigil/releases/latest/download/vigil.json`),
  or copy `vigil.json` into a Scoop bucket's `bucket/` directory (its
  `checkver` and `autoupdate` fields track future GitHub Releases automatically).
- **Homebrew**: Modern Homebrew (4.3+) requires formulae to live in a tap.
  Commit `vigil.rb` under `Formula/vigil.rb` in a Homebrew tap repository, or
  install it from a local tap:
  ```sh
  brew tap-new "$USER/local"
  cp vigil.rb "$(brew --repo "$USER/local")/Formula/vigil.rb"
  brew install "$USER/local/vigil"
  ```
