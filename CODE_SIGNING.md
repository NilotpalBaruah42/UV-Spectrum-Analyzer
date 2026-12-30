# SignPath Foundation Code Signing Setup

This guide lists the steps to activate SignPath Foundation signing for **all future releases** and to rebuild/re-sign **existing releases (`v0.2.0` and `v1`)** once SignPath approves the project.

> **Important:** SignPath Foundation only signs binaries built directly from source in a verifiable CI pipeline (GitHub Actions). Locally built release assets cannot be uploaded for signing; existing releases must be rebuilt from their git tags using `.github/workflows/release.yml`.

## 1. Before Submitting the Application

1. Ensure **MFA** is enabled on your GitHub account (`@NilotpalBaruah42`).
2. Merge the PR containing `.github/workflows/ci.yml`, `.github/workflows/release.yml`, and the **Code signing policy** section in `README.md`.
3. Update the **Releases** page notes (for `v0.2.0` and `v1`) to include a link or reference to the **Code signing policy** section in `README.md` (required for SignPath's Download URL check).
4. Submit the application at [https://signpath.org/apply](https://signpath.org/apply) with:
   - **Repository URL:** `https://github.com/NilotpalBaruah42/UV-Spectrum-Analyzer`
   - **Homepage URL:** `https://github.com/NilotpalBaruah42/UV-Spectrum-Analyzer`
   - **Download URL:** `https://github.com/NilotpalBaruah42/UV-Spectrum-Analyzer/releases`
   - **Build System:** `GitHub Actions`
   - **Privacy Policy URL:** leave blank (covered by the offline statement in `README.md`)

## 2. Configure GitHub Secrets & Variables After Approval

In **GitHub → Settings → Secrets and variables → Actions**:

**Secrets**
- `SIGNPATH_API_TOKEN` — API token from SignPath for the GitHub Actions CI user.

**Variables**
- `SIGNPATH_ORGANIZATION_ID` — Your SignPath organization ID (UUID).
- `SIGNPATH_PROJECT_SLUG` — Your SignPath project slug (e.g. `uv-spectrum-analyzer`).
- `SIGNPATH_SIGNING_POLICY_SLUG` — Your SignPath signing policy slug (e.g. `release-signing`).
- `SIGNPATH_EXE_ARTIFACT_CONFIG_SLUG` *(optional)* — Artifact configuration slug for `uv-spectrum-analyzer.exe`.
- `SIGNPATH_INSTALLER_ARTIFACT_CONFIG_SLUG` *(optional)* — Artifact configuration slug for `UV-Spectrum-Analyzer-*-setup.exe`.

In SignPath, configure artifact metadata restrictions so `ProductName` matches `UV Spectrum Analyzer` and `ProductVersion` matches the release version.

## 3. Re-sign Existing Releases (`v0.2.0` and `v1`)

After configuring the secrets/variables above:

1. Go to **GitHub → Actions → Release & Code Signing → Run workflow** (on branch `main`).
2. Run once with:
   - `tag`: `v0.2.0`
   - `publish_release`: `true`
3. Approve the two signing requests in SignPath (app executable, then NSIS installer).
4. Repeat with:
   - `tag`: `v1`
   - `publish_release`: `true`
5. Approve the two signing requests in SignPath.

The workflow verifies Authenticode signatures (`Valid`), recalculates `SHA256SUMS.txt` from the signed binaries, and replaces the unsigned assets on each GitHub Release via `--clobber`.

## 4. Future Releases

Push any version tag matching `v*` (e.g. `v0.3.0`). The workflow automatically tests, builds, submits both signing requests to SignPath, verifies signatures, generates `SHA256SUMS.txt`, and publishes the GitHub Release.

Once the first signed release is live, update the **Code signing status** note in `README.md` to remove the "pending approval" wording.
