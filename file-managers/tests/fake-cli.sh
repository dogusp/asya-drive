#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# asya-drive-cli in the tests: writes down how it was called. The arguments, one a line, go to
# $ASYA_DRIVE_FAKE_OUT.args and what it read to $ASYA_DRIVE_FAKE_OUT.paths, which appears last and
# whole.
set -eu
printf '%s\n' "$@" > "$ASYA_DRIVE_FAKE_OUT.args"
if [ -e "/proc/$$/fd/57" ]; then
    echo "fd 57 is open" >> "$ASYA_DRIVE_FAKE_OUT.args"
fi
cat > "$ASYA_DRIVE_FAKE_OUT.part"
mv "$ASYA_DRIVE_FAKE_OUT.part" "$ASYA_DRIVE_FAKE_OUT.paths"
exit "${ASYA_DRIVE_FAKE_STATUS:-0}"
