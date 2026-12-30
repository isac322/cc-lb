# cc-lb server release

The root Cargo workspace version is the `cc-lb-server` release version. The five public crates use literal package versions with `release-plz.toml`; the server uses the git-only `release-plz-server.toml`.

Server source tags use `cc-lb-vX.Y.Z`. Docker and Helm use the plain `X.Y.Z` version. The workflows never publish a `latest` image tag.

## Cut a release

1. Create a branch containing only `Cargo.toml`, `Cargo.lock`, and `CHANGELOG.md` changes.
2. Set `[workspace.package].version` and every internal `version = "<old>"` pin under `[workspace.dependencies]` in the root `Cargo.toml` to the chosen SemVer. Leave the `0.x` plugin crate versions to release-plz. Prerelease identifiers are allowed; build metadata (`+...`) is not.
3. Refresh `Cargo.lock`:

   ```bash
   cargo metadata --format-version 1 > /dev/null
   ```

   Then check it:

   ```bash
   cargo metadata --locked --format-version 1 > /dev/null
   ```

4. Move the release notes from `Unreleased` to the chosen version and date. If the notes exceed GitHub's limit, the Release keeps Breaking, Upgrade notes and Security in full, shortens the rest, and links to the CHANGELOG.
5. Open the pull request with the exact title `chore: release cc-lb vX.Y.Z`.
6. Merge only after every required check passes.

On the release PR, `verify server release artifacts` builds the release notes, smoke-tests the amd64 production image, verifies the source-stamped chart, and runs actionlint. `release docker build` builds the image from the Docker context on all four architectures, and the split `proxy` and `admin` targets on amd64. `CI gate` requires both.

`publish-auth-cli` also builds the `cc-lb-auth` archives on the release PR. Both macOS archives are built on Intel runners, because hosted arm64 runners are often unavailable. `smoke test (aarch64-apple-darwin)` then runs the arm64 binary on an arm64 runner. It is not a required check and does not run while publishing. If GitHub cancels it for lack of a runner, the release can go on, but run the arm64 binary on a Mac before you merge.

After merge, `release-server` verifies that the workspace version changed and invokes release-plz. Release-plz creates immutable tag `cc-lb-vX.Y.Z` and a draft GitHub Release. Separate GHA jobs then run in parallel from that tag: `publish-docker` (followed by `publish-chart`) and `publish-auth-cli` (builds 5 platform archives + `SHA256SUMS.txt` and attaches them to the draft Release), and finally `publish-release` prepends the changelog and un-drafts the Release.

After the Release is public, `smoke test published cc-lb-auth (aarch64-apple-darwin)` installs the published arm64 binary and runs it. If only this job failed or was cancelled, the release is complete and `resume` does not apply. Run the installer below on an Apple silicon Mac instead. If the binary does not run, cut the next patch version.

Stable versions publish immutable Docker tag `X.Y.Z`. Moving tags `X.Y` and `X` update only if this is the newest published stable server release for that prefix. Prereleases publish only their exact tag.

## Development image

The `dev` branch has a separate, mutable test image at `ghcr.io/isac322/cc-lb:dev`. The `publish-dev-image` workflow builds only `linux/arm64` and runs on every push to `dev`; it also supports a manual rebuild from that branch. The workflow records the source commit in `org.opencontainers.image.revision` and verifies the published image's platform and revision before it succeeds.

This image is for development and test deployments. It is not a server release artifact, does not replace immutable versioned images, and must not be used as a stable production reference. Promote `dev` to `master` through the normal pull request process when the tested changes are ready.

## Inspect a release

Set the operator-entered version and inspect all four release surfaces:

```bash
VERSION=X.Y.Z
TAG="cc-lb-v$VERSION"
REVISION="$(git rev-list -n1 "$TAG")"

gh run list --workflow release-server.yml --branch master
gh release view "$TAG" --json tagName,isDraft,isPrerelease,url
```

The expected artifacts are:

- source tag: `cc-lb-vX.Y.Z`
- image: `ghcr.io/isac322/cc-lb:X.Y.Z`
- chart: `oci://ghcr.io/isac322/charts/cc-lb --version X.Y.Z`
- auth CLI binaries (`cc-lb-auth` attached to the Release):
  - `cc-lb-auth-vX.Y.Z-aarch64-apple-darwin.tar.gz`
  - `cc-lb-auth-vX.Y.Z-x86_64-apple-darwin.tar.gz`
  - `cc-lb-auth-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz`
  - `cc-lb-auth-vX.Y.Z-aarch64-unknown-linux-musl.tar.gz`
  - `cc-lb-auth-vX.Y.Z-x86_64-pc-windows-msvc.zip`
  - `cc-lb-auth-vX.Y.Z-SHA256SUMS.txt`
- GitHub Release: published, not draft

Verify the `cc-lb-auth` Release assets and installers (download to a temporary file before executing):

```bash
# Unix (macOS / Linux)
tmp_installer="$(mktemp)"
rc=0
if curl -fsSL --proto '=https' --tlsv1.2 -o "$tmp_installer" \
  "https://raw.githubusercontent.com/isac322/cc-lb/$TAG/scripts/install-auth.sh"; then
  sh "$tmp_installer" --version "$VERSION" || rc=$?
else
  rc=$?
fi
rm -f "$tmp_installer"
test "$rc" -eq 0
```

```powershell
# Windows (PowerShell)
$ErrorActionPreference = "Stop"
$tmpInstaller = Join-Path ([System.IO.Path]::GetTempPath()) ("install-auth-" + [System.Guid]::NewGuid().ToString("N") + ".ps1")
try {
  Invoke-WebRequest -UseBasicParsing -Uri "https://raw.githubusercontent.com/isac322/cc-lb/cc-lb-vX.Y.Z/scripts/install-auth.ps1" -OutFile $tmpInstaller
  & $tmpInstaller -Version "X.Y.Z"
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
finally {
  Remove-Item -LiteralPath $tmpInstaller -Force -ErrorAction SilentlyContinue
}
```

Verify the packaged chart metadata from a temporary directory:

```bash
tmp_chart="$(mktemp -d)"
helm pull oci://ghcr.io/isac322/charts/cc-lb \
  --version "$VERSION" \
  --destination "$tmp_chart"
tar -xzf "$tmp_chart/cc-lb-$VERSION.tgz" -C "$tmp_chart"
python3 scripts/chart_metadata.py verify \
  --chart "$tmp_chart/cc-lb/Chart.yaml" \
  --version "$VERSION" \
  --revision "$REVISION"
```

The Docker workflow separately verifies that the exact image and any moving aliases carry `org.opencontainers.image.revision=$REVISION`, and that `cc-lb --version` contains `$VERSION`.

## Resume an infrastructure failure

Never rerun a failed job blindly. First identify and fix the workflow, runner, credential, network, or registry defect that caused the failure.

A failed artifact job leaves the GitHub Release as a draft. Confirm that the immutable tag still points to the reviewed release commit:

```bash
VERSION=X.Y.Z
TAG="cc-lb-v$VERSION"
TARGET_SHA="$(git rev-list -n1 "$TAG")"
gh release view "$TAG" --json isDraft,tagName
```

Then dispatch the orchestrator:

```bash
gh workflow run release-server.yml \
  -f operation=resume \
  -f version="$VERSION" \
  -f target_sha="$TARGET_SHA"
```

Resume fails unless the Release is still draft, the tag points to `target_sha`, and any existing exact image, chart, or draft `cc-lb-auth` Release asset matches the same source revision/SHA-256. Matching artifacts are reused; absent artifacts are published before `publish-release` un-drafts the Release.

`resume` takes the notes script from the dispatched branch and the source from the tag, so a script defect can be fixed on master.

## Recover a missed automatic run

Use this only when the release pull request merged but no source tag or GitHub Release was created.

```bash
VERSION=X.Y.Z
TARGET_SHA=<reviewed-release-pr-merge-commit>

gh workflow run release-server.yml \
  -f operation=start \
  -f version="$VERSION" \
  -f target_sha="$TARGET_SHA"
```

The target must be reachable from `master`. Its root workspace version must equal `VERSION` and must differ from its first parent's workspace version. The `start` operation invokes the same git-only release-plz command as the automatic path.

## Source defect after tagging

Never move or delete an immutable `cc-lb-vX.Y.Z` source tag, overwrite a public GitHub Release, or reuse a published image or chart version.

If the tagged source is defective:

1. Leave the failed draft Release and immutable tag as evidence.
2. Fix the source on a normal pull request.
3. Cut the next patch version through a new dedicated server release pull request.

Explicit resume always rebuilds or verifies artifacts from the existing immutable tag. It is not a way to publish later `master` content under an old version.

## Storage migrations and rollback

Server releases apply their SQLite and PostgreSQL migrations at startup, and migrations are forward-only. After a release that adds migrations has run against a database, an earlier server version is not supported on that database. For example, SQLite `0096` and PostgreSQL `0133` add the API-key workspace column and the key-access and reported-usage tables. Fix a defective release forward with the next patch version, as described above. To roll back, restore a database backup taken before the upgrade.

## Inconsistent tag and Release state

The orchestrator fails closed when the tag and GitHub Release disagree. Examples include a tag without a Release, a draft Release without its tag, or a tag that points to a different commit.

Stop and record:

- the failed Actions run URL;
- the tag target SHA;
- whether the GitHub Release is absent, draft, or published;
- whether the exact image or chart version exists;
- the source revision recorded by any existing artifact.

Do not delete or move public state as a shortcut. Repair a tag-without-Release failure only after confirming the tag points to the reviewed release commit and no existing artifact points to different source content. Create the matching draft Release for that immutable tag, then use explicit `resume`. Escalate any other inconsistent state for repository-owner review before changing public release data.
