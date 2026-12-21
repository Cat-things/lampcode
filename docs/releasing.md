# Releasing

## Once: the signing key

The app only installs an update that is signed with this key. Whoever has the key can ship code to everyone who turned updates on, and without it nobody can: installed copies would have to be updated by hand. Keep a copy somewhere safe and offline.

1. Create it outside the repository, and choose a password when it asks:

   ```sh
   pnpm --filter lampcode tauri signer generate -w ~/lampcode-update.key
   ```

2. On GitHub, under **Settings → Secrets and variables → Actions**, add:

   | Kind | Name | Value |
   |---|---|---|
   | Secret | `TAURI_SIGNING_PRIVATE_KEY` | the contents of `~/lampcode-update.key` |
   | Secret | `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | the password |
   | Variable | `LAMPCODE_UPDATE_PUBKEY` | the contents of `~/lampcode-update.key.pub` |

3. Under **Settings → Advanced Security**, turn on **Private vulnerability reporting**. SECURITY.md sends people there.

## Every release

1. Set the new version in `app/src-tauri/tauri.conf.json` and `app/src-tauri/Cargo.toml`, run `cargo check` so `Cargo.lock` follows, and add a section to `CHANGELOG.md`.
2. Merge to `main` and wait for CI.
3. To try the packages first, start the **release** workflow by hand on GitHub. It attaches them to the run and publishes nothing.
4. Tag the commit:

   ```sh
   git tag v0.1.0 && git push origin v0.1.0
   ```

5. The workflow builds the packages, signs the Windows setup and the AppImage, checks both signatures against the public key, and makes a **draft** release. Install at least the Windows setup and one Linux package from it.
6. Publish the draft as a normal release, not as a pre-release. The updater, the install script and the website look at GitHub's "latest" release, which skips pre-releases. Publishing also rebuilds the website.
7. For Arch, copy the release's `PKGBUILD` to the `lampcode-bin` package on the AUR.

A version is `X.Y.Z` without a suffix, because the updater ignores anything else. Never replace the files of a published release: make a new version.

## What a release contains

| File | |
|---|---|
| `LampCode_X.Y.Z_x64-setup.exe` and `.sig` | Windows installer, updates itself |
| `LampCode_X.Y.Z_x64-portable.zip` | Windows, unpack and run. Settings still go to your user profile. |
| `LampCode_X.Y.Z_amd64.AppImage` and `.sig` | Any Linux, updates itself |
| `LampCode_X.Y.Z_amd64.deb`, `LampCode-X.Y.Z-1.x86_64.rpm` | The package is called `lamp-code`, the program `lampcode` |
| `PKGBUILD` | For Arch, made from the `.deb` |
| `SHA256SUMS` | Checksums of all of the above. The install script needs it. |

The packages include `resources/THIRD_PARTY_LICENSES.txt`, which `scripts/build-licenses.mjs` collects from the libraries at build time.
