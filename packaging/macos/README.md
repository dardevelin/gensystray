# GenSysTray.app (macOS)

`app.sh` builds, signs and notarizes the macOS app. It needs Xcode's command line tools, the
Rust targets `aarch64-apple-darwin` and `x86_64-apple-darwin`, and the team's Developer ID
Application certificate in the keychain.

```sh
packaging/macos/app.sh doctor     # identities and the notary profile; asks nothing
packaging/macos/app.sh build      # universal dist/GenSysTray.app (arm64 + x86_64, macOS 11+)
packaging/macos/app.sh sign       # Developer ID, hardened runtime, timestamp; verified
packaging/macos/app.sh notarize   # uploads to Apple, staples, writes the zip and .sha256
```

`build` and `sign` never leave the machine. `notarize` uploads the app to Apple; it stops before
the upload when the notary profile does not work.

## Decisions

| What | Value | Why |
|---|---|---|
| Bundle ID | `com.dbrasdasilva.gensystray` | the owner's convention for all apps. v2 shipped as `org.gensystray.app`; v3 is a new major version, so the change was made there. The config lives in `~/.config`, so nothing needs migrating; users add the app to Login Items again. |
| Notary profile | `gensystray-notarize-msign` (override: `GENSYSTRAY_NOTARY_PROFILE`) | the keychain profile with gensystray's own app-specific password; no other product uses it. |
| Team | `4B2J377Y8K` | |
| Signing identity | the team's Developer ID Application certificate that expires last, by SHA-1 | renewals leave duplicates, which make a name ambiguous |
| Entitlements | none | gensystray needs none under the hardened runtime |

## Setting up a new machine

The owner enrols the notary profile once, in a terminal (not through an agent):

```sh
packaging/macos/app.sh setup
```

It asks for the Apple ID; `notarytool` then asks for the app-specific password (hidden) and
checks it with Apple before it saves the profile.
