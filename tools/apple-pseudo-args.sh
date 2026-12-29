#!/usr/bin/env bash
# The launch arguments that show a Debug app in the pseudo-locale named by
# SUNRISE_PSEUDO (`accented` or `rtl`), or nothing when it is unset.
#
# `-SunrisePseudoLocale` is the app's own switch (generated/Strings.swift). The
# other two are what Xcode's right-to-left pseudolanguage passes: AppKit and
# UIKit read them and mirror the layout, whatever the language.
set -euo pipefail

case "${SUNRISE_PSEUDO:-}" in
  '') ;;
  accented) echo "-SunrisePseudoLocale accented" ;;
  rtl) echo "-SunrisePseudoLocale rtl -AppleTextDirection YES -NSForceRightToLeftWritingDirection YES" ;;
  *)
    echo "SUNRISE_PSEUDO is accented or rtl, not '$SUNRISE_PSEUDO'" >&2
    exit 1
    ;;
esac
