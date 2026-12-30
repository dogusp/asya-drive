// SPDX-License-Identifier: GPL-3.0-or-later
//
// The packages for Windows and macOS bring their own Qt. Some variables of the environment have Qt load libraries from
// other places: with one of them any program of the user's could start the window with a library of its own inside, and the
// daemon would take what that does for the window's wishes (ARCHITECTURE §8, "The daemon and its clients").
#pragma once

namespace asya_drive {

// Takes those variables out of this process's environment. Call it in `main` before any thread starts and before Qt reads them.
void forget_foreign_places();

} // namespace asya_drive
