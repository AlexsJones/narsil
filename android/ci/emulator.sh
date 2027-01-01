#!/usr/bin/env bash
# Drive the app in the emulator that is running, against a narsil of its own on this machine.
# Screenshots are left in android/shots. NARSIL_BIN is the program.
set -euo pipefail
cd "$(dirname "$0")/.."
demo=$(mktemp -d)
app=io.github.alexsjones.narsil.preview
export NARSIL_HOME=$demo/n NARSIL_RUNTIME_DIR=$demo/r NARSIL_MOCK_SCRIPT=$PWD/ci/script.txt
trap '"$NARSIL_BIN" stop || true' EXIT
mkdir -p "$demo/shop/tests"
cd "$demo/shop"
git init -q . && git -c user.name=demo -c user.email=demo@example.org commit -q --allow-empty -m "Start"
"$NARSIL_BIN" setup --yes --provider mock --no-test
"$NARSIL_BIN" run --auto "How much disk is the build using?"
"$NARSIL_BIN" run --auto "Release notes for 2.4"
"$NARSIL_BIN" phone on --no-serve
link=$("$NARSIL_BIN" phone pair --host 10.0.2.2 | grep -o 'narsil://pair[^ ]*')
cd - > /dev/null

adb shell cmd uimode night no
# A slow emulator says that its own launcher is not responding, over whatever is being looked at.
adb shell settings put global hide_error_dialogs 1
adb shell am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS > /dev/null || true
# The keyboard on the screen, as on a phone, though the emulator has one of its own.
adb shell settings put secure show_ime_with_hard_keyboard 1
adb install -r -t app/build/outputs/apk/debug/app-debug.apk
adb install -r -t app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk
# (am says 0 whatever came of the tests: what it prints is what tells.)
adb shell am instrument -w -e link "$(printf %s "$link" | base64 -w0)" $app.test/androidx.test.runner.AndroidJUnitRunner | tee "$demo/said"
rm -rf shots && mkdir shots
adb exec-out run-as $app tar c -C files shots | tar x || true
if ! grep -q "^OK (" "$demo/said"; then
  adb logcat -d -t 400 '*:W' | tail -150
  adb exec-out screencap -p > shots/failed.png
  exit 1
fi
