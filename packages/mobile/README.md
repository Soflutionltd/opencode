# ArcCode for iPhone

Follow the agents that work on your Mac, answer their questions, allow or refuse their commands and start a conversation. Written in Flutter.

The phone talks to the ArcCode service of the Mac and to nothing else, over the same Wi-Fi network, or through a relay that cannot read what it carries (`packages/relay`):

- The Mac shows a QR code in Settings › iPhone. It holds the addresses of the Mac, the fingerprint of its certificate and a code that works once, for five minutes.
- The link is TLS 1.3. The phone accepts only the certificate whose fingerprint it scanned.
- The phone signs in with a token of its own, kept in the keychain. The Mac keeps only its digest, and can remove the phone at any time.
- The Mac offers a phone the few routes this app uses (`packages/core/native/agent/host/src/phones.rs`), and no others.
- Allowing a command asks for Face ID.
- Dictation is recognised on the iPhone.

"Try without a Mac" shows made-up conversations (`lib/demo.dart`).

## Work on it

```sh
flutter analyze
flutter test
dart format -l 110 lib test
flutter build ios --simulator --debug
```

The version in `pubspec.yaml` follows the one of ArcCode. The icon is drawn in `ios/icon.svg`.
