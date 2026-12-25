---
status: living
---

# Releasing the macOS app

Operator runbook for the `.dmg` half of a Sunrise release: the secrets it
needs, how to produce each one, what the pipeline does with them, and how to
check by hand that what came out is what a stranger's Mac will accept. The
update feed every *installed* copy reads is here too, under
[§The update feed](#the-update-feed), because it is signed by the same release
and operated by the same person.

Everything else about a release — the tag, the CLI tarballs, the container
image, the notes — is `.github/workflows/release.yml` and needs nothing from
you beyond pushing the tag. [§Two version trains](#two-version-trains) says
which tag.

**iOS is a different runbook and does not exist yet.** The `ios-release` job
uploads to App Store Connect and no-ops, visibly, until eight further secrets
(three of them provisioning profiles, one per bundle the app ships) and an App
Store Connect app record exist.
[ADR-0039](../11-adr/0039-ios-distribution.md) §Decision 5 is that list, and
the App Group and App IDs to register before the profiles can be issued.

**Web is not in this runbook either.** The `web-pages` job deploys the web
client to Cloudflare Pages and no-ops, visibly, until the owner creates the
`sunrise-web` Pages project and the `CLOUDFLARE_API_TOKEN` and
`CLOUDFLARE_ACCOUNT_ID` secrets.
[`web.md`](./web.md#self-host-vs-managed-cloud) §Self-host vs managed cloud
says how to turn it on.

**Why this shape:** [ADR-0031](../11-adr/0031-macos-distribution.md). The short
version is that the app is not sandboxed
([`desktop.md`](./desktop.md) §Sandboxing), the Mac App Store requires the
sandbox, and a self-hosted relay should not be somebody else's review decision.

## Two version trains

Sunrise releases on two trains, and a tag releases exactly one of them
([ADR-0064](../11-adr/0064-two-version-trains.md)). Neither number carries
compatibility meaning ([ADR-0042](../11-adr/0042-v0-forever.md) §1); the
protocol surfaces do.

| Train | Version lives in | Tag | What the tag ships |
|---|---|---|---|
| core | `[workspace.package] version` in the root `Cargo.toml` | `core-vX.Y.Z`, `core-vX.Y.Z-rc.N` | the CLI and server tarballs (`binaries`), the multi-arch `sunrise-server` image for `linux/amd64` and `linux/arm64` (`image-build`, then `image`), the Helm chart at `oci://ghcr.io/justin13888/charts/sunrise-server` (`chart`) |
| app | `version` in the root `package.json` | `app-vX.Y.Z`, `app-vX.Y.Z-rc.N` | this runbook's `.dmg` and update feed, the iOS upload, the web deployment |

To cut a core release, bump `Cargo.toml`, merge, then tag the merge commit:

```
git tag -a core-v0.2.0 -m "Sunrise core 0.2.0"
git push origin core-v0.2.0
```

A core release is finished once its commit is a baseline: add the tagged commit
to the `cross-version` matrix in `.github/workflows/ci.yml`, so every later merge
is tested against the build people now run
([ADR-0083](../11-adr/0083-one-write-format.md) §2). Drop none of the older
entries.

To cut an app release, bump the root `package.json` **and every copy of it** —
each `apps/*/package.json` and `packages/*/package.json` `version`, and
`MARKETING_VERSION` in `apps/apple/project.yml` — merge, then tag
`app-vX.Y.Z` the same way. The publish gate in `ci.yml` fails the pull request
if a copy was missed, and names it; `verify` checks the tag against the root
`package.json` and `MARKETING_VERSION` again before anything is built.

A tag's notes are the changelog since the train's previous tag, the
artifacts and their checksums. To open them with words of your own — what a
prerelease is for, what to try, how to report a problem — commit
`.github/release-notes/<tag>.md` (for example
`.github/release-notes/app-v0.1.0.md`) before pushing the tag. The
`release` job puts it above the changelog, which is the part cut first when
the notes run long.

A bare `vX.Y.Z` tag triggers nothing. `v0.1.0-rc.1`, cut before the split, is
read as an app release by the update feed and as the predecessor of each
train's first release notes.

A core release never becomes GitHub's `latest` release; the `release` job
creates it with `make_latest=false`. That is what keeps
[§The update feed](#the-update-feed)'s URL pointing at an app release.

## The eight secrets

All eight are **repository secrets** (Settings → Secrets and variables →
Actions → Repository secrets). Only the repository owner can create them. Until
all eight exist, **every app tag push fails** — in the `verify` job, with a
message naming the ones that are missing, before anything is built. A core tag
does not need them. That placement is deliberate twice over: the alternative
to failing is an unsigned `.dmg` on the Releases page that nobody notices until
a user tries to open it, and the alternative to failing *early* is an app tag
whose iOS build or web deployment went out and whose Release never appeared.

Two error messages, not one, and the split is on purpose: the first seven are
about the file a stranger downloads, and the eighth is about the feed every
already-installed copy reads. Both are printed before the job exits, so one
failed run tells you everything that is missing.

| Secret | What it is | Used by |
|---|---|---|
| `MACOS_CERTIFICATE_P12` | Base64 of a `.p12` holding the **Developer ID Application** certificate *and* its private key | `security import` into the job's temporary keychain |
| `MACOS_CERTIFICATE_PASSWORD` | The password set when exporting that `.p12` | the same `security import` |
| `MACOS_TEAM_ID` | The 10-character Apple Developer Team ID | `DEVELOPMENT_TEAM` on the archive, `teamID` in the export options plist |
| `MACOS_PROVISIONING_PROFILE` | Base64 of the **Developer ID** provisioning profile for `net.justinchung.sunrise`, which grants the app's `keychain-access-groups` | installed into Xcode's profiles directory; named on the archive and in the export options plist's `provisioningProfiles` |
| `APPLE_API_KEY_P8` | Base64 of the App Store Connect API key file, `AuthKey_<KEYID>.p8` | `xcrun notarytool --key` |
| `APPLE_API_KEY_ID` | That key's id — the `<KEYID>` in the filename | `xcrun notarytool --key-id` |
| `APPLE_API_ISSUER_ID` | The issuer UUID for the App Store Connect account | `xcrun notarytool --issuer` |
| `SPARKLE_ED_PRIVATE_KEY` | The base64 EdDSA private key `generate_keys -x` exports — the key that signs the update feed and every `.dmg` in it | `sign_update --ed-key-file` in the `macos-app` and `appcast` jobs |

`MACOS_TEAM_ID` is not confidential — a team id is embedded in every signature
this pipeline produces and is readable from any released build. It is a secret
anyway so that there is exactly one place to look for "the things a release
needs from Apple", and so that adding it does not also mean explaining when to
use a repository variable instead.

### Prerequisite: an Apple Developer Program membership

A Developer ID Application certificate and the notary service both require a
paid membership. There is no free path to a notarized build.

### `MACOS_CERTIFICATE_P12` and `MACOS_CERTIFICATE_PASSWORD`

You need the certificate **and** its private key in one file. The private key
exists only on the Mac that generated the signing request, so do this on that
Mac.

1. If you have no Developer ID Application certificate yet, create one at
   [developer.apple.com](https://developer.apple.com/account/resources/certificates/list)
   → Certificates → **+** → **Developer ID Application**, uploading a
   certificate signing request from Keychain Access (Keychain Access →
   Certificate Assistant → Request a Certificate From a Certificate
   Authority → *Saved to disk*). Download the resulting `.cer` and open it,
   which installs it into your login keychain beside its key.
2. In **Keychain Access**, select the *login* keychain and the **My
   Certificates** category. Find `Developer ID Application: <your name>
   (<TEAMID>)` and expand its disclosure triangle — if there is no private key
   underneath it, you are on the wrong Mac and the export will not contain what
   the pipeline needs.
3. Right-click the certificate → **Export "Developer ID Application: …"**,
   choose *Personal Information Exchange (.p12)*, save it as
   `developer-id.p12`, and set an export password. That password is
   `MACOS_CERTIFICATE_PASSWORD`. Use a real one; it protects the private key in
   transit and at rest in GitHub.
4. Check the export before you trust it, so a `.p12` with no key fails here
   rather than twenty minutes into a macOS runner:

   ```
   openssl pkcs12 -in developer-id.p12 -passin pass:'<the password>' -info -nodes \
     | grep -E 'friendlyName|BEGIN PRIVATE KEY'
   ```

   You must see a `friendlyName` naming
   `Developer ID Application: … (<TEAMID>)` **and** a `BEGIN PRIVATE KEY`
   line. If the key is absent the export did not include it — go back to
   step 2 and check the disclosure triangle.
5. Base64 it and put the result in `MACOS_CERTIFICATE_P12`. macOS's `base64`
   emits one unwrapped line, which is what you want:

   ```
   base64 -i developer-id.p12 | pbcopy
   ```

6. Delete the `.p12`. The copy in your keychain is the one you keep, and a
   private key in a Downloads folder is a private key somebody else will find.

### `MACOS_PROVISIONING_PROFILE`

The Release build's entitlements (`apps/apple/macOS/Sunrise.entitlements`)
carry `keychain-access-groups`, which moves the app onto the data-protection
keychain. It is a **restricted** entitlement: macOS kills a binary carrying it
before `main` unless a provisioning profile from the signing team grants it,
and a Developer ID signature alone is not that grant.
[`desktop.md`](./desktop.md) §The data-protection keychain is not a one-line
entitlement has the measurement. Create the certificate above first — the
profile names it.

1. [developer.apple.com](https://developer.apple.com/account/resources/identifiers/list)
   → Identifiers → **+** → **App IDs** → *App*. Description `Sunrise`,
   **Explicit** Bundle ID `net.justinchung.sunrise`, the one App ID the macOS
   and iOS apps share ([ADR-0039](../11-adr/0039-ios-distribution.md)), so it
   may already exist from the iOS setup. Tick **Time Sensitive
   Notifications**: the Release entitlements carry
   `com.apple.developer.usernotifications.time-sensitive` (wind-down,
   [`notifications.md`](../08-features/notifications.md) §Wind-down), and only
   a profile issued after the App ID gained the capability grants it. If the
   App ID already exists, enable the capability on it and regenerate the
   profile in step 2; an older profile does not carry it. No other capability
   is expected to need ticking: a macOS profile grants the team's keychain groups
   (`<TEAMID>.*`) by default, and the App Group the app uses is
   team-prefixed, which Developer ID grants without a profile. That second
   half is unverified against a real profile: once the archive names a
   manual profile, Xcode may check `com.apple.security.application-groups`
   against it and refuse. It would refuse at archive, before anything is
   signed or shipped; the troubleshooting row for
   `… doesn't include the com.apple.security.application-groups entitlement`
   says what to do. Apart from the capability, skip this step if the App ID exists.
2. Profiles → **+** → under *Distribution*, **Developer ID** → App ID
   `net.justinchung.sunrise` → the **Developer ID Application** certificate whose
   `.p12` is `MACOS_CERTIFICATE_P12` → name it, e.g. `Sunrise Developer ID`.
   The name is what the pipeline refers to the profile by, and it reads it out
   of the profile itself, so any name works. **Generate**, and download the
   `.provisionprofile`.
3. Check it before you trust it, so a wrong profile fails here rather than on
   a macOS runner:

   ```
   security cms -D -i Sunrise_Developer_ID.provisionprofile | plutil -p - \
     | grep -E 'application-identifier|keychain-access-groups|time-sensitive|ProvisionsAllDevices|ExpirationDate' -A2
   ```

   You must see `com.apple.application-identifier` =
   `<TEAMID>.net.justinchung.sunrise`, a `keychain-access-groups` array (normally
   `<TEAMID>.*`), `com.apple.developer.usernotifications.time-sensitive =>
   true`, `ProvisionsAllDevices => true` — which is what makes it a
   Developer ID profile rather than a development one — and an
   `ExpirationDate` in the future. The pipeline asserts the same five things
   before it builds.
4. Base64 it into `MACOS_PROVISIONING_PROFILE`:

   ```
   base64 -i Sunrise_Developer_ID.provisionprofile | pbcopy
   ```

The profile is bound to the certificate it names. **Renewing the Developer ID
certificate means regenerating the profile against the new one** and replacing
both secrets together; a profile for the old certificate fails the archive.
The profile also expires on its own, and the pipeline refuses an expired one by
name.

### `APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`

Notarization uses an App Store Connect API key rather than an Apple ID and an
app-specific password. The key is revocable on its own, carries no access to
your Apple ID, and does not stop working when a password changes.

1. [App Store Connect](https://appstoreconnect.apple.com/access/integrations/api)
   → Users and Access → **Integrations** → App Store Connect API → Team Keys.
2. **+**, name it something like `notarization`, and give it the **Developer**
   access role. Notarization needs no more than that.
3. Download the `AuthKey_<KEYID>.p8`. **Apple lets you download it once.**
4. `APPLE_API_KEY_ID` is the `<KEYID>` in the filename, also shown in the KEY ID
   column.
5. `APPLE_API_ISSUER_ID` is the **Issuer ID** shown above the key table. It is a
   UUID and it is the same for every key on the team.
6. `APPLE_API_KEY_P8` is the file, base64'd in one line:

   ```
   base64 -i AuthKey_<KEYID>.p8 | pbcopy
   ```

Check the three work together before trusting a tag to them:

```
xcrun notarytool history --key AuthKey_<KEYID>.p8 --key-id <KEYID> --issuer <ISSUER-UUID>
```

An empty history is a pass. An authentication error means one of the three is
wrong, and the message does not say which.

### `SPARKLE_ED_PRIVATE_KEY`

This is the key that signs the update feed and every disk image listed in it.
[ADR-0038](../11-adr/0038-macos-update-feed.md) is what it is for and why it is
*subordinate* to the Developer ID certificate in lifecycle rather than a second,
co-equal trust root. Read it before treating this as just another secret, and
read the paragraph in its Context headed "what this does not buy" before
treating subordinate as meaning harmless: Sparkle accepts an update on **either**
credential, so whoever holds this key can ship code to every installed Mac.

It is created once, and creating it has **two halves that must land together**:
the private key becomes the secret, and the public key is committed. A release
with one and not the other fails — deliberately, in both directions.

1. Get Sparkle's tools. The release workflow pins the version and its SHA-256
   in `.github/scripts/sparkle-tools.sh`; use the same one, and check the pin
   in `apps/apple/project.yml` agrees:

   ```
   .github/scripts/sparkle-tools.sh /tmp/sparkle
   ```

2. Generate the pair. The private key goes into your login keychain and the
   public key is printed:

   ```
   /tmp/sparkle/bin/generate_keys
   ```

   If a key already exists in your keychain this prints that one rather than
   replacing it, which is what you want: one key serves every app.

3. Put the printed public key into `apps/apple/project.yml`, as the macOS
   target's `SUPublicEDKey`. It is not confidential — it is in every shipped
   bundle — and it belongs in the tree so that what a build trusts is
   reviewable from a checkout rather than injected by CI. Commit it.

4. Export the private key and put it in the `release` environment's
   `SPARKLE_ED_PRIVATE_KEY`, never in a repository secret:

   ```
   ( umask 077 && /tmp/sparkle/bin/generate_keys -x sparkle-private.key )
   gh secret set SPARKLE_ED_PRIVATE_KEY --repo justin13888/Sunrise --env release < sparkle-private.key
   rm -P sparkle-private.key
   ```

   The file holds one base64 line. Delete it afterwards; the copy in your
   keychain is the one you keep.

**Do not lose it, and do not put it on the machine that hosts the downloads.**
Sparkle's own guidance is the second half of that sentence, and here the
"machine that hosts the downloads" is GitHub — which is why the key lives in
the `release` environment, read by two jobs and nowhere else, and why it is
written to a `umask 077` file for the width of one `sign_update` call and
deleted immediately.

**What guards it (#1434).** Whoever holds this key can ship code to every
installed Mac (ADR-0038), so three things stand between the key and a workflow
run:

- **It is an environment secret, not a repository secret.** Only the jobs that
  declare `environment: release` (`verify`, `macos-app` and `appcast`) can read
  it. A workflow pushed on some other branch cannot.
- **The environment deploys only from `app-v*` and `core-v*` tags and from
  `master`** (`master` for a manual dry run from the Actions tab).
- **It waits for the owner's approval.** Each of the three jobs pauses in
  *Review deployments* until the owner approves it, so a release needs up to
  three approvals: `verify` at the start, `macos-app` right after it, and
  `appcast` at the end.

The **Release tags** ruleset lets only a repository admin create, move or
delete an `app-v*`, `core-v*` or `v*` tag. That covers `GITHUB_TOKEN`, a bot,
and any collaborator with write access. The Apple signing secrets are still
repository secrets; moving them into the environment as well would put the
Developer ID certificate behind the same gate.

#### Rotating it

Rotation is a release, not an incident procedure, and it works because the
Developer ID certificate vouches for the change:

1. `generate_keys` a new pair on a clean keychain (or another Mac).
2. Put the new public key in `project.yml`'s `SUPublicEDKey` and commit.
3. Replace the `release` environment's `SPARKLE_ED_PRIVATE_KEY` with the new private key.
4. Tag a release.

Installed copies accept the new key because the `.dmg` carrying it is Developer
ID signed with the **unchanged** certificate. **Never change the certificate
and the key in the same release** — Sparkle allows changing one or the other,
not both, and a release that changes both is a release no installed copy can
verify. A certificate renewal and a key rotation are two tags.

Rotation does not un-sign anything the old key already signed. Someone who took
a copy can still present an old, genuinely signed feed to a client that has not
seen the rotation; what they cannot do is get code installed, because the app's
code-signature check is a separate gate they do not hold.

## What the pipeline does with them

`.github/workflows/release.yml`, job `macos-app`, on `macos-26`:

0. **Preflight**, in `verify` rather than in this job. Checks all eight secrets
   are non-empty and stops the whole workflow if any is not. Only the boolean
   `secrets.X != ''` crosses into that job — no key material — because all it
   has to know is whether the secret exists.
1. **`mise run apple-xcframework`.** The repository's own task, building the
   three-slice `SunriseCore.xcframework` and the generated Swift bindings from
   *this tag's* source. Nothing is consumed from another workflow.
2. **A temporary keychain.** `security create-keychain` under `$RUNNER_TEMP`,
   the `.p12` imported into it, `set-key-partition-list` so `codesign` is not
   blocked on a UI prompt that a runner cannot answer, and the keychain
   prepended to the search list. It is deleted in an `always()` step, so a
   failed archive or a rejected notarization does not leave a private key
   behind.

   The step then **asserts** that the keychain holds a valid `Developer ID
   Application` identity, and fails the job when it does not. The assertion is
   the load-bearing part: `security find-identity` exits 0 whether it found an
   identity or none, so running it proves only that `security` ran. On failure
   the step prints the identity listing without `-v` (which includes identities
   that are not currently valid, and names the reason) and the keychain's
   certificates, because the `-v` output alone cannot separate the causes that
   leave no valid identity at all.

   **Then the provisioning profile.** `MACOS_PROVISIONING_PROFILE` is decoded,
   unwrapped with `security cms -D`, and **asserted** before anything is
   built: its App ID is `$MACOS_TEAM_ID.net.justinchung.sunrise`, it provisions
   all devices (a Developer ID profile, not a development one), it grants a
   `keychain-access-groups` entry and
   `com.apple.developer.usernotifications.time-sensitive`, and it has not
   expired. Every failing check
   is reported, then the job stops. It is then copied into Xcode's profiles
   directory under its own UUID, and its Name is what the next two steps
   refer to it by.
3. **`xcodegen generate` then `xcodebuild archive`** on the `Sunrise` macOS
   scheme, `-destination 'generic/platform=macOS'`, `-configuration Release`,
   with `ARCHS=arm64`, `CODE_SIGN_STYLE=Manual`, `CODE_SIGN_IDENTITY="Developer
   ID Application"`, `DEVELOPMENT_TEAM=$MACOS_TEAM_ID`, the profile, and
   `OTHER_CODE_SIGN_FLAGS=--timestamp`. The hardened runtime is **not** passed
   here; `project.yml` carries it (see below).

   The profile reaches the `Sunrise` target alone, as
   `PROVISIONING_PROFILE_SPECIFIER='$(SUNRISE_PROFILE_$(TARGET_NAME))'` plus
   `SUNRISE_PROFILE_Sunrise=<the profile's Name>`. A plain specifier on the
   command line would apply to every target the scheme builds, including the
   embedded `SunriseWidgets` extension, whose bundle id the profile does not
   match; the reference resolves to the profile for the app and to nothing for
   the extension, which needs none.
   `MARKETING_VERSION` is passed from the tag. `verify` has already refused a
   tag that disagrees with `project.yml`'s, so this restates the same number
   and keeps the About box and the file name from ever disagreeing.

   **`ARCHS=arm64` is not optional**, and it is the one setting a local
   `mise run macos-app` does not teach you. That task builds Debug at
   `-destination 'platform=macOS,arch=arm64'`, where `ONLY_ACTIVE_ARCH=YES`
   settles the architecture. An archive is Release at
   `generic/platform=macOS`, where `ARCHS` falls back to `$(ARCHS_STANDARD)` —
   `arm64 x86_64` — and the Intel half fails to link:

   ```
   ld: symbol(s) not found for architecture x86_64
   note: '…/out/SunriseCore.xcframework' is missing architecture(s)
         required by this target (x86_64)
   ```

   `mise.toml`'s `macos_slices` is `aarch64-apple-darwin` alone, and
   `release.yml`'s `binaries` matrix records why: *"x86_64-apple-darwin — no
   Intel Mac target is claimed by the app"*. A universal build means adding
   that triple to `macos_slices` first. Until then, arm64 is the product, and
   the artifact's name says so.
4. **`xcodebuild -exportArchive`** with a `method: developer-id`,
   `signingStyle: manual` export options plist whose `provisioningProfiles`
   maps `net.justinchung.sunrise` to the profile. The step then **asserts** that
   the exported app's signed entitlements carry `keychain-access-groups` =
   `<TEAMID>.net.justinchung.sunrise` and
   `com.apple.developer.usernotifications.time-sensitive` = `true`, and that
   `Sunrise.app/Contents/embedded.provisionprofile` exists. A profile that
   silently failed to embed would otherwise sign, notarize and staple without
   complaint and be found by the first user whose Mac kills the app.
5. **Notarize and staple the app**, then build the `.dmg` around the stapled
   copy, sign it, **notarize and staple the `.dmg` too**. Two submissions, and
   the first is the one that makes an offline first launch work — see ADR-0031.
6. **Verify**, with the same commands listed below, so a signature that does
   not satisfy Gatekeeper fails the release rather than the user.
7. **Checksum and update-feed signature.**
   `sunrise-<version>-aarch64-apple-darwin.dmg`, a `.sha256`, and an
   `appcast-item.json` holding the `.dmg`'s EdDSA signature and the bundle's
   own version numbers. All three are computed on the machine that produced the
   file and **after stapling**, because stapling rewrites the `.dmg` and a
   signature taken before it would describe something nobody downloads. The
   `release` job attaches them.
8. **The update feed**, in the `appcast` job, after the Release exists. See
   below.

### One setting that is overridden rather than committed

- **`DEVELOPMENT_TEAM`.** `project.yml` has it empty, which is correct: a team
  id belongs in the secret, not in a committed file, and an empty value is what
  keeps `mise run macos-app` working for a contributor who has no Apple
  account.

`ENABLE_HARDENED_RUNTIME` used to be the second, overridden to `YES` on the
archive command line over a `NO` in the project file. It is now
`ENABLE_HARDENED_RUNTIME: YES` in `project.yml`'s `settings.base` and is passed
nowhere, which is what makes a local `xcodebuild archive` the same bundle this
job signs. The setting changes how the process runs — library loading is
restricted and the DYLD environment variables are ignored — so a difference
there was one nobody could see until the notary service or a user's crash
report reported it. It is unrelated to the App Sandbox, which stays off; see
[`desktop.md`](./desktop.md) §Sandboxing.

## The update feed

[ADR-0038](../11-adr/0038-macos-update-feed.md) is the decision. Operationally
there are four things to know.

**Where it lives.** `appcast.xml` is an asset of the GitHub Release. The app
fetches it through
`https://github.com/justin13888/Sunrise/releases/latest/download/appcast.xml`,
which is the `SUFeedURL` in `project.yml`.

**Why it is uploaded twice on a prerelease.** GitHub's `latest` alias skips
prereleases. A stable tag becomes `latest` and carries the fresh feed; a
prerelease does not move the alias, so the `appcast` job also writes the
regenerated feed onto the current stable release. Without that second upload a
beta subscriber would never be offered the beta, because the file their Mac
fetches would predate it.

**Before the first stable release there is no feed.** The alias resolves to
nothing, and the workflow says so with a warning rather than passing silently.
Nothing is lost — there are no installed copies yet — and cutting a stable
release closes it. The first app release therefore has to be a stable tag: while
no stable app release exists, GitHub falls back to the newest stable *core*
release as `latest` (a core release is created with `make_latest=false`, which
stops it taking the alias from an app release but not from nothing), and the
`appcast` job of an app prerelease then fails on its `core-v*` guard.
`app-v0.1.0` was cut stable for that reason.

**How to check one by hand.** Download the feed and verify its embedded
signature and one enclosure:

```
curl -fL -o appcast.xml \
  https://github.com/justin13888/Sunrise/releases/latest/download/appcast.xml
/tmp/sparkle/bin/sign_update --verify appcast.xml
```

`sign_update --verify` on a feed reads the signature embedded at the end of the
file and needs no second argument. For an individual download, take the
`sparkle:edSignature` out of the item's `<enclosure>` and check it against the
file:

```
/tmp/sparkle/bin/sign_update --verify \
  sunrise-<version>-aarch64-apple-darwin.dmg '<the edSignature value>'
```

Both use the private key in your keychain to derive the public key, so they are
checking the feed against *your* key — which is the question an operator has,
and not the same as the question the app asks, which is whether it matches the
`SUPublicEDKey` in the bundle. Those agree when step 3 of
[`SPARKLE_ED_PRIVATE_KEY`](#sparkle_ed_private_key) was done.

## Verifying a release by hand

Do this on the file you downloaded from the Releases page, not on a local
build, and ideally on a Mac that has never seen the app. Downloading through a
browser is what sets the quarantine flag, which is what makes the check mean
something.

```
shasum -a 256 sunrise-<version>-aarch64-apple-darwin.dmg
```

Compare with the `### Checksums` block in the release notes.

### The disk image

```
spctl -a -vvv -t install sunrise-<version>-aarch64-apple-darwin.dmg
xcrun stapler validate sunrise-<version>-aarch64-apple-darwin.dmg
```

`spctl` must print `accepted` and `source=Notarized Developer ID`.
`source=Developer ID` without `Notarized` means the file is signed but its
ticket is missing — notarization or stapling did not happen. `stapler validate`
must print `The validate action worked!`.

### The app inside it

Mount the image and check the bundle:

```
hdiutil attach sunrise-<version>-aarch64-apple-darwin.dmg
codesign -dv --verbose=4 /Volumes/Sunrise*/Sunrise.app
spctl -a -vvv -t exec /Volumes/Sunrise*/Sunrise.app
xcrun stapler validate /Volumes/Sunrise*/Sunrise.app
hdiutil detach /Volumes/Sunrise*
```

In the `codesign -dv --verbose=4` output, four fields carry the whole claim:

| Field | Must say | Why it matters |
|---|---|---|
| `Authority` | `Developer ID Application: … (<TEAMID>)`, then `Developer ID Certification Authority`, then `Apple Root CA` | An ad-hoc or self-signed build has one `Authority` line or none |
| `TeamIdentifier` | your team id, **not** `not set` | `not set` means ad-hoc; Gatekeeper will refuse it after a download |
| `flags` | includes `runtime` | The hardened runtime. Without it the build could not have been notarized, so its absence means the artifact is not the one CI produced |
| `Timestamp` | a real date | A secure timestamp from Apple's TSA. Without it the signature stops verifying the day the certificate expires |

`spctl -a -vvv -t exec` must again print `accepted` and
`source=Notarized Developer ID`.

Note the two assessment types: **`-t install` for the disk image** and **`-t
exec` for the app**. They are different Gatekeeper policies and a file can pass
one and fail the other, which is exactly the failure mode the two-submission
flow above exists to avoid.

### The real test

Drag `Sunrise.app` out of the mounted image to `/Applications`, **turn off
Wi-Fi**, and double-click it. It must open with no dialog. If it opens only
with the network on, the app's own notarization ticket is missing and the
`.dmg`'s ticket is doing the work — see ADR-0031 on why both are stapled.

## Dry runs while the secrets do not exist

The packaging path is testable without any Apple credential:

Actions → **Release** → *Run workflow* → tick **`unsigned_macos_dmg`**.

That builds the xcframework, archives, packages
`sunrise-<version>-aarch64-apple-darwin-UNSIGNED.dmg`, checksums it and
uploads it as a workflow artifact. It creates no tag, no Release and no
registry push — `verify` marks the run as a dry run and the `binaries`,
`image-build`, `image`, `chart` and `release` jobs skip.

What it does **not** exercise, and cannot: the keychain import, the
provisioning profile (the dry run archives `CODE_SIGNING_ALLOWED=NO`, which
embeds no entitlements and so needs no profile), `xcodebuild
-exportArchive` and its entitlement assertion (there is no export method that produces an unsigned Developer
ID export, so the dry run lifts the `.app` straight out of the archive
instead), both notarization submissions, the stapling, and the update feed —
the `.dmg`'s EdDSA signature, and the whole `appcast` job, which needs a
Release to describe and so never runs on a dispatch. Those are the steps the
secrets exist for.

The appcast *generator* is exercised on every pull request instead, by
`ci.yml`'s `appcast-contract` job over `.github/scripts/test_appcast.py`. What
that asserts is the part a dry run could not reach anyway: which release lands
on which channel, and whether a signature in hand describes the bytes being
advertised.

The artifact it produces will not open on a Mac after a download. That is the
correct behaviour and it is why the file name says `UNSIGNED`.

## Troubleshooting

| Symptom | Cause |
|---|---|
| `Missing repository secret(s): …` | The `verify` job's preflight step, on an app tag. Create the named secrets above, then delete and re-push the tag. |
| `tag app-v… implies app version …, but package.json says …` or `… but apps/apple/project.yml's MARKETING_VERSION says …` | The tag and the app train disagree. Bump every copy ([§Two version trains](#two-version-trains)), merge, and tag the merge commit. The core train's version is `Cargo.toml`'s and gives `tag core-v… implies core version …` instead. |
| `errSecInternalComponent` from `codesign` | `security set-key-partition-list` did not run or did not match the keychain password. The workflow does it; a local reproduction usually has not. |
| `No Developer ID Application identity in the signing keychain` | The keychain step's assertion. The `.p12` decoded and imported, but the keychain holds no *valid* `Developer ID Application` identity: exported without its private key, a different certificate type, an expired certificate, or a chain that does not validate on the runner. The listings printed under the error say which — an expired or untrusted certificate appears in the non-`-v` identity list with its reason, and a `.p12` that carried no key leaves a certificate but no identity. |
| `No signing certificate "Developer ID Application" found` from `xcodebuild` | Usually a valid identity that does not match `MACOS_TEAM_ID`, since the assertion above intercepts the missing-private-key case earlier under its own message. Check the team in the identity's name against the secret; a keychain search-list or partition-list problem affecting the `xcodebuild` step alone can also reach here. |
| `The provisioning profile is for a different app or team`, `… is not a Developer ID profile`, `… grants no keychain access group`, `… does not grant time-sensitive notifications`, or `… has expired` | The profile step's assertions, each naming the one check that failed. Regenerate the profile as [`MACOS_PROVISIONING_PROFILE`](#macos_provisioning_profile) describes — Developer ID type, App ID `net.justinchung.sunrise`, the same team as `MACOS_TEAM_ID` — and replace the secret. |
| `xcodebuild archive` reports the profile does not include the signing certificate | The profile was generated against a different Developer ID Application certificate than the one in `MACOS_CERTIFICATE_P12`, usually after a certificate renewal. Regenerate the profile against the current certificate. |
| `xcodebuild archive` reports the profile `doesn't include the com.apple.security.application-groups entitlement` | Xcode checked the App Group against the manual profile, which the runbook could not confirm before the first signed tag. On the App ID `net.justinchung.sunrise`, enable **App Groups**, regenerate the Developer ID profile, confirm with the step-3 command (add `application-groups` to its pattern) that it lists the team-prefixed group `<TEAMID>.net.justinchung.sunrise`, replace `MACOS_PROVISIONING_PROFILE`, and re-push the tag. Then correct step 1 of [`MACOS_PROVISIONING_PROFILE`](#macos_provisioning_profile) to say the capability is required. |
| `The exported app does not carry its keychain access group`, `… does not carry the time-sensitive entitlement`, or `… embeds no provisioning profile` | The export's post-condition. The archive and export ran, but the bundle they produced would either run on the login keychain or be killed by AMFI on launch. The signed entitlements are printed above the error. Check that `apps/apple/project.yml` still points the `Sunrise` target's Release `CODE_SIGN_ENTITLEMENTS` at `macOS/Sunrise.entitlements`, and that the export options plist's `provisioningProfiles` key is the app's bundle id. |
| notarytool: `Team is not yet configured for notarization` | The Apple Developer Program membership is not active, or the account has not accepted the current agreements. |
| notarytool status `Invalid`, log says `The executable does not have the hardened runtime enabled` | `ENABLE_HARDENED_RUNTIME: YES` is missing from `apps/apple/project.yml`'s `settings.base`, or a target overrode it back to `NO`. |
| notarytool status `Invalid`, log says `The signature does not include a secure timestamp` | `--timestamp` did not reach `codesign`, usually because `OTHER_CODE_SIGN_FLAGS` was overridden elsewhere. |
| `stapler` fails with `Error 65` | The submission is notarized but Apple's ticket has not propagated yet. It is a retry, not a rebuild. |
| A core tag pushed an image to GHCR but created no Release | A `binaries` leg or the `chart` job failed after `image` had already pushed. `release` runs only when nothing its train ran failed, so it did not — which is the intended failure mode: no Release is better than one advertising an artifact that does not exist. Fix the cause and re-run the failed jobs; `release` runs on the same tag. An app tag cannot reach this state: it pushes no image. |
| A core tag's run shows a failed `image-build` leg or `image`, and no chart or Release followed | Which step failed decides what exists. An `image-build` leg failed: nothing was tagged and the other leg's digest is unreferenced. `image` failed in **Merge and tag** (a registry flake): no tag, or not every tag, was written. `image` failed in **Attest build provenance** (a Sigstore flake): **Merge and tag** had already written every tag, so the image is pullable under them but carries no provenance, and `gh attestation verify` fails on it. In each case `chart` and `release` did not run. Fix the cause and **Re-run failed jobs**: a re-run of `image` alone reads the legs' digest artifacts from the original run, rewrites the same tags over the same digests, and attests the index again. Those are kept for 7 days; after that `image` finds no digests and fails before writing the index, and only **Re-run all jobs** recovers, rebuilding both legs. |
| `release` fails in **Create release** with `Validation Failed (HTTP 422)` and `body is too long (maximum is 125000 characters)` | The notes for the tag's range were longer than GitHub accepts. `core-v0.2.0` hit it: every commit since `v0.1.0-rc.1` plus GitHub's own PR list came to ~193,000 characters (#1412). `.github/scripts/release-notes.py` now keeps the body under 100,000 characters: the artifacts and checksums stay whole, GitHub's PR list is left out first, then the changelog is cut at an item and ends with `… and N more commits not listed here`, linking the full comparison. A tag cut before that fix cannot be repaired by **Re-run failed jobs**, because a re-run uses the workflow file at the tagged commit and fails the same way. Everything before `release` has already shipped (on a core tag, the image and chart are on GHCR), so recover in one of two ways. **By hand**, while the run's artifacts last (7 days): download them with `gh run download <run-id> -p 'binaries-*' -D artifacts` and flatten them with `mkdir dist && mv artifacts/*/* dist/` (a pattern download puts each artifact in its own directory; for an app tag `gh run download <run-id> -n macos-app -D dist` needs no flattening), build a body by running the **Release notes** step's script by hand from a checkout that has the fix, create the Release with the name, `--prerelease` and `--latest` setting the **Create release** step would have used (a core Release is never `latest`), then upload `dist/*.tar.gz dist/*.sha256` (for an app tag, `dist/*.dmg dist/*.sha256 dist/appcast-item.json`; `appcast` needs a successful `release` in the same run, so the update feed only names that Release from the next app tag's run, which makes the next patch tag the better recovery for an app tag). **Or cut the next patch tag** once the fix is on `master`. The failed tag gets no Release, and the new tag's notes start from it because the predecessor is found by tag, not by Release, so say in the new Release that it also carries the failed tag's changes. |
| A published Release has the tarballs but no `.dmg` | Expected for a `core-v*` release, which ships the CLI, the server and the image. The `.dmg` is on the `app-v*` releases. |
| `The update feed resolves to a core release` | Somebody marked a `core-v*` release as `latest` by hand, so `SUFeedURL` finds no `appcast.xml` and no installed copy is offered anything. Mark the newest stable `app-v*` release as latest, then re-run `appcast`. |
| `The app cannot verify the update feed it ships with` | `SUPublicEDKey` is empty in `apps/apple/project.yml` while `SPARKLE_ED_PRIVATE_KEY` exists. The pair is created in one sitting; do step 3 of [`SPARKLE_ED_PRIVATE_KEY`](#sparkle_ed_private_key) and re-push the tag. |
| `Sparkle pin mismatch` | `apps/apple/project.yml`'s `exactVersion` and `.github/scripts/sparkle-tools.sh`'s `SPARKLE_VERSION` disagree. Bumping Sparkle means moving both, plus the tools tarball's SHA-256. |
| `Sparkle tools checksum mismatch` | The pinned tarball hashed differently from `SPARKLE_SHA256`. Nothing was extracted and nothing was signed. Either the pin was bumped without its hash, or the asset changed under a released tag — which is worth looking into before updating the number. |
| `app-v… is the release being published and it produced no feed item` | The `appcast` job could not find this tag's `appcast-item.json` on its Release. The `macos-app` job writes it and the `release` job uploads it; one of those did not. Re-run them, then re-run `appcast`. |
| `… is N bytes on the Release and M bytes in appcast-item.json` | The `.dmg` attached to that Release is not the file that was signed — a manual re-upload, most likely. The signature is over specific bytes, so the feed refuses to advertise them. Re-run that tag's `macos-app` and `release`. |
| `No stable release is serving the update feed yet` | A warning, not a failure: only prereleases exist, and GitHub's `latest` alias skips those. Cut a stable release. |
| An old release has no feed item and is not in the appcast | Expected. Releases predating this pipeline carry no sidecar and cannot grow one; the generator skips them with a note. |

## Related

- [ADR-0031](../11-adr/0031-macos-distribution.md) — why direct download, why
  not the App Store, and what that forced.
- [ADR-0038](../11-adr/0038-macos-update-feed.md) — the update feed, and why
  its EdDSA key is subordinate to the Developer ID certificate.
- [ADR-0039](../11-adr/0039-ios-distribution.md) — iOS, which this runbook does
  not cover, and the eight secrets it will need.
- [ADR-0064](../11-adr/0064-two-version-trains.md) — the two version trains,
  and why nothing publishes to a registry.
- [ADR-0027](../11-adr/0027-v1-self-host-first.md) — self-host-first, which is
  half of the argument.
- [`desktop.md`](./desktop.md) — §Sandboxing and §Update channel.
- [`overview.md`](./overview.md) §Distribution — the per-client channel table.
- [`../06-server/self-hosting.md`](../06-server/self-hosting.md) — the other
  half of a release, for the operator running the relay.
