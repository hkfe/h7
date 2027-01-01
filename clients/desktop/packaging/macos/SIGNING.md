# Signing the macOS app

Not done: the app is unsigned until the owner decides otherwise. This is what
macOS makes of it now, and what each step up would need.

## Now: unsigned

The linker marks each program, but nothing seals the app as a whole.
`npm run package:check` prints what Gatekeeper says of it:

    H7.app: code has no resources but signature indicates they must be present

An app that was built on the same Mac opens. One that a browser downloaded
carries the mark `com.apple.quarantine`, and macOS takes the missing seal for
a broken one. Its words for that are:

> "H7" is damaged and can't be opened. You should move it to the Trash.

There is no "Open Anyway" for that message. After checking the file against
SHA256SUMS, and once H7 is in Applications, this takes the mark off:

    xattr -dr com.apple.quarantine /Applications/H7.app

The words are from macOS 27.3's own texts, chosen by what `spctl` and
`syspolicy_check distribution` say of a copy marked by hand. The message
itself has not been seen on a downloaded copy yet.

Without a signature macOS also knows the app only by its contents, so it may
ask again about folders and other permissions after each update.

## An ad hoc seal

`"signingIdentity": "-"` under `bundle.macOS`, and no `--no-sign` in
`scripts/package.ts`. It needs no account, key or certificate and names
nobody. A downloaded copy should then get the milder "Apple could not verify"
message, which System Settings > Privacy & Security can override with "Open
Anyway". Not tried.

## Signed and notarised

Opens with a plain question whether to open an app from the internet.

What the owner needs:

- a membership in the Apple Developer Program (paid, yearly);
- a certificate of the kind *Developer ID Application*. Its name is shown to
  users;
- a key for Apple's notary service: an App Store Connect API key (better for
  CI), or an Apple ID with an app-specific password and the team's ID.

What changes here:

1. `--no-sign` goes from `scripts/package.ts` for a signed build.
2. tauri reads the rest from the environment, so nothing secret is in the
   repository:

   | Variable | What |
   | --- | --- |
   | `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD` | the certificate with its key, a .p12 in base64, and its password |
   | `APPLE_API_KEY`, `APPLE_API_ISSUER`, `APPLE_API_KEY_PATH` | the notary key: its ID, the issuer and the .p8 file |
   | or `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` | the same with an Apple ID |

   In CI they belong in an environment that only releases can use, never in a
   job that runs for pull requests.
3. tauri signs `h7-server`, `h7-desktop` and then the app, with the hardened
   runtime notarising asks for, sends the app to Apple and staples the answer
   to it. It signs the .dmg but does not notarise it.
4. An entitlements file (`bundle.macOS.entitlements`) with
   `com.apple.security.automation.apple-events`: under the hardened runtime a
   command that claude runs could not control another app without it. The same
   goes for what else [Info.plist](Info.plist) gives a reason for:
   `com.apple.security.device.audio-input`, `...device.camera`,
   `...personal-information.calendars` (reminders too),
   `...personal-information.addressbook` and
   `...personal-information.photos-library`. Not tried. Nothing else is known
   to be needed: the Luau in h7-server is built without its
   compiler to machine code, and the page runs in WebKit's own processes.
5. `check.ts` checks any seal it finds with `codesign --verify --deep
   --strict` and prints who signed and what Gatekeeper says. For signed
   releases it should refuse anything but `source=Notarized Developer ID`.

The identifier `lol.adam.h7` should be settled before the first signed
release: macOS keeps permissions, and WebKit its data, by it.
