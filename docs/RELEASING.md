# Releasing Beadboard

End-to-end release runbook for cutting a new SemVer release of **Beadboard** (`green-creeper/beadboard`) and updating the Homebrew Cask tap (`green-creeper/homebrew-tap`).

---

## 1. Pre-Release Quality Gates

Ensure `main` is clean and all checks pass with zero warnings:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --lib
cargo test --test bd_integration
```

---

## 2. Bump Semantic Version

Update `version` in `Cargo.toml` (e.g. `0.1.0` → `0.1.1` or `0.2.0`) and refresh `Cargo.lock`:

```bash
# Edit version = "X.Y.Z" in Cargo.toml, then:
cargo check --all-targets
git add Cargo.toml Cargo.lock
git commit -m "chore: bump version to vX.Y.Z"
```

*(Note: `scripts/bundle-macos.sh` reads `version` dynamically from `Cargo.toml` — no manual script edits needed.)*

---

## 3. Build, Sign & Package macOS Release Archive

```bash
./scripts/bundle-macos.sh
```

This produces:
- `dist/Beadboard.app` — release binary + `assets/Beadboard.icns` + `Info.plist`, ad-hoc bundle-signed (`codesign --force --deep --sign -`)
- `dist/Beadboard-vX.Y.Z-macos-arm64.zip` — release archive (`ditto -c -k --sequesterRsrc --keepParent`)
- `dist/Beadboard-vX.Y.Z-macos-arm64.zip.sha256` — SHA-256 checksum

Verify the bundle signature and grab the SHA-256:

```bash
codesign -dvv dist/Beadboard.app
cat dist/Beadboard-vX.Y.Z-macos-arm64.zip.sha256
```

Confirm `Info.plist entries=...` and `Sealed Resources version=2` appear in `codesign -dvv`.

---

## 4. Tag, Push & Publish GitHub Release

```bash
git tag -a vX.Y.Z -m "Beadboard vX.Y.Z"
git push origin main --tags

gh release create vX.Y.Z \
  dist/Beadboard-vX.Y.Z-macos-arm64.zip \
  dist/Beadboard-vX.Y.Z-macos-arm64.zip.sha256 \
  --repo green-creeper/beadboard \
  --title "Beadboard vX.Y.Z" \
  --generate-notes
```

*(Alternatively, trigger the manual GitHub Actions workflow `.github/workflows/release.yml` via `workflow_dispatch` with `tag = vX.Y.Z`.)*

---

## 5. Update Homebrew Cask Tap (`green-creeper/homebrew-tap`)

Update `Casks/beadboard.rb` in `https://github.com/green-creeper/homebrew-tap`:
- Set `version "X.Y.Z"`
- Set `sha256 "<sha256 from step 3>"`
- Keep the `postflight` quarantine-clear hook (`xattr -cr "#{appdir}/Beadboard.app"`) until Apple Developer notarization is enabled.

### Cask Template (`Casks/beadboard.rb`)

```ruby
cask "beadboard" do
  version "X.Y.Z"
  sha256 "<SHA256>"

  url "https://github.com/green-creeper/beadboard/releases/download/v#{version}/Beadboard-v#{version}-macos-arm64.zip"
  name "Beadboard"
  desc "Native GPU-accelerated multi-project desktop control plane for Beads (bd)"
  homepage "https://github.com/green-creeper/beadboard"

  depends_on arch: :arm64
  depends_on macos: ">= :ventura"

  app "Beadboard.app"

  postflight do
    system_command "/usr/bin/xattr",
                   args: ["-cr", "#{appdir}/Beadboard.app"],
                   sudo: false
  end

  zap trash: [
    "~/.config/beadboard",
  ]

  caveats <<~EOS
    Beadboard requires the Beads CLI (`bd` v1.4.0+):
      https://github.com/gastownhall/beads
  EOS
end
```

---

## 6. Smoke-Test Local Homebrew Upgrade

```bash
brew update
brew upgrade --cask green-creeper/tap/beadboard
open /Applications/Beadboard.app
```
