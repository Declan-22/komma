# Releasing Komma & Auto-Updater Setup

Komma ships installers and silent in-app updates for all 6 targets:
- **Windows x64** (`Komma-Setup-windows-x64.exe`)
- **Windows ARM64** (`Komma-Setup-windows-arm64.exe`)
- **macOS Apple Silicon** (`Komma-macos-arm64.dmg` + `Komma-macos-arm64.tar.gz`)
- **macOS Intel** (`Komma-macos-x64.dmg` + `Komma-macos-x64.tar.gz`)
- **Linux x64** (`Komma-linux-x64.tar.gz` + `install.sh`)
- **Linux ARM64** (`Komma-linux-arm64.tar.gz` + `install.sh`)

---

## 1. One-Time Cloudflare R2 Setup (~2 minutes)

1. In the **Cloudflare Dashboard**, go to **R2 Object Storage → Create bucket** and name it `komma-releases`.
2. Open the bucket → **Settings → Custom Domains → Connect Domain** and attach `releases.komma.so` (Cloudflare automatically provisions DNS + SSL).
3. Go to **R2 → Manage R2 API Tokens → Create API token**:
   - Permission: **Object Read & Write** scoped to `komma-releases`.
   - Copy the **Account ID**, **Access Key ID**, and **Secret Access Key**.
4. In your GitHub repository (**Settings → Secrets and variables → Actions**), add:
   - `R2_ACCOUNT_ID`
   - `R2_ACCESS_KEY_ID`
   - `R2_SECRET_ACCESS_KEY`
   - `R2_BUCKET` = `komma-releases`

Once those 4 secrets exist, every release automatically publishes to `https://releases.komma.so`:
- Auto-updater manifest: `https://releases.komma.so/latest.json`
- Stable website download links:
  - `https://releases.komma.so/latest/Komma-Setup-windows-x64.exe`
  - `https://releases.komma.so/latest/Komma-Setup-windows-arm64.exe`
  - `https://releases.komma.so/latest/Komma-macos-arm64.dmg`
  - `https://releases.komma.so/latest/Komma-macos-x64.dmg`
  - `https://releases.komma.so/latest/Komma-linux-x64.tar.gz`
  - `https://releases.komma.so/latest/Komma-linux-arm64.tar.gz`
  - Linux one-liner: `curl -fsSL https://releases.komma.so/install.sh | sh`

---

## 2. Cutting a New Release

1. Bump `version` once in `[workspace.package]` in `Cargo.toml` (shared by both `komma` and `komma-llm`, and automatically embedded into Windows `.exe` version info and macOS `Info.plist`).
2. Commit, tag, and push:
   ```bash
   git add Cargo.toml Cargo.lock
   git commit -m "Release v0.2.0"
   git tag v0.2.0
   git push origin main --tags
   ```
3. GitHub Actions (`.github/workflows/release.yml`) builds all 4 targets in parallel, generates `latest.json` with SHA-256 checksums, uploads to Cloudflare R2, and creates a GitHub Release archive.

---

## 3. Optional: Enabling Apple Code Signing & Notarization Later

When you join the Apple Developer Program ($99/yr), add these GitHub Actions secrets and signing + notarization will turn on automatically:
- `APPLE_CERTIFICATE_P12_BASE64` (base64-encoded Developer ID Application `.p12`)
- `APPLE_CERTIFICATE_PASSWORD`
- `APPLE_KEYCHAIN_PASSWORD` (any random string for the temp CI keychain)
- `APPLE_SIGNING_IDENTITY` (e.g. `Developer ID Application: Your Name (TEAMID)`)
- `APPLE_ID`
- `APPLE_TEAM_ID`
- `APPLE_APP_SPECIFIC_PASSWORD`

---

## 4. Testing the Auto-Updater Locally

You can test the full update flow locally without pushing a release:
1. Build a test installer/archive and generate a local `latest.json` pointing to `http://127.0.0.1:8787/...`.
2. Serve `dist/` locally (e.g. `python -m http.server 8787 --directory dist`).
3. Run Komma with:
   ```powershell
   $env:KOMMA_UPDATE_URL = "http://127.0.0.1:8787/latest.json"
   cargo run
   ```
4. Open **Settings → Updates** or wait 5 seconds for the background poller to download, verify SHA-256, and show the **"Restart to update"** pill in the sidebar.
