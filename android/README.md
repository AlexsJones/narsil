# narsil for Android

narsil's sessions from a phone, over your own tailnet. How to install and use it is in
[docs/phone.md](../docs/phone.md), with the protocol it speaks.

- `core/` is Kotlin with nothing of Android in it: the protocol, the connection and keeping it up, and
  what a conversation looks like as things happen in it. Its tests run on any machine, and
  `LiveTest` pairs with a real narsil when `NARSIL_BIN` names one.
- `app/` is the screens (Jetpack Compose), the WebSocket (OkHttp), and the token, which is kept
  encrypted by a key in the phone's keystore.
- `ci/emulator.sh` uses the app in an emulator against a narsil with a scripted model, and takes the
  pictures.

```sh
cargo build                                   # in the repository: the narsil to test against
cd android
NARSIL_BIN=$PWD/../target/debug/narsil ./gradlew :core:test
./gradlew :app:installDebug                   # onto a phone or an emulator
```

It needs JDK 17 or later and the Android SDK. Each push builds it, and puts the result on the branch
[`android-preview`](https://github.com/AlexsJones/narsil/tree/android-preview).

`app/debug.keystore` is here so that one preview installs over another. It is not a secret and says
nothing of who made a build. A build for a store is signed with a key that is not in the repository.
