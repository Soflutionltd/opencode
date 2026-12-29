# ArcCode for iPhone

Chat with or without a project, follow the agents that work on your Mac, answer their questions, and allow or refuse their commands. Written in Flutter.

| Page | What it has |
|---|---|
| Chat | A chat that belongs to no project, with the model of your choice |
| Projects | The projects of the Mac: their conversations, their files and the instructions of their agents |
| Code | The conversations of every project |
| To do | The commands to allow, the questions, and what agents left you to decide |

A task can work in a copy of its project. The files an agent changed are under its reply: read them line by line, comment them, undo them, or have the agent save them on GitHub.

The menu on the left has the pinned conversations, the projects and the chats. Pins stay on the phone.

The phone talks to the ArcCode service of the Mac and to nothing else, over the same Wi-Fi network, or through a relay that cannot read what it carries (`packages/relay`):

- The Mac shows a QR code in Settings › iPhone. It holds the addresses of the Mac, the fingerprint of its certificate and a code that works once, for five minutes.
- The link is TLS 1.3. The phone accepts only the certificate whose fingerprint it scanned.
- The phone signs in with a token of its own, kept in the keychain. The Mac keeps only its digest, and can remove the phone at any time.
- The Mac offers a phone the few routes this app uses (`packages/core/native/agent/host/src/phones.rs`), and no others.
- Allowing a command asks for Face ID, and so do deleting a conversation and saving on GitHub.
- A phone may rename, archive or delete a conversation change its model and move it to a project. It can have a conversation ask before every action, and never less.
- A phone reads the files of a project, by the id of that project, and nothing outside its folder.
- Dictation is recognised on the iPhone, and replies are read aloud with its own voices.

"Try without a Mac" shows made-up conversations (`lib/demo.dart`).

## Work on it

```sh
flutter analyze
flutter test
dart format -l 110 lib test
flutter build ios --simulator --debug
```

The version in `pubspec.yaml` follows the one of ArcCode. The icon is drawn in `ios/icon.svg`.
