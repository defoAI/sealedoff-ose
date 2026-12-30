// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Declares whether this process is quiet: a test that puts nothing on the screen and posts nothing.
//
// Where it fits:
// - quiet.m sets gQuiet and says what quiet means. The files that would show or post something ask it first.
// - Only a build with the self-tests' hooks can be quiet. In any other build gQuiet is the constant 0.
#ifdef SO_SELF_TEST
#include <stdatomic.h>
#include <stdbool.h>
extern _Atomic bool gQuiet;
#else
#define gQuiet 0
#endif
