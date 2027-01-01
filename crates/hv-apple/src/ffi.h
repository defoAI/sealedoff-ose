// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Declares every C function between this crate's Rust and its Objective-C.
//
// Rules for all of them, unless a function's own comment says otherwise:
// - A `void *` named `handle` was made by one of these functions. Rust owns it until it passes it to the matching
//   `_release` function.
// - Text and bytes that are passed in are copied before the call returns.
// - `err` receives the reason of a failure as a C string, cut to `err_len` bytes.
// - A function that returns `int` and takes `err` returns 0 for success and -1 for a failure. `so_shm_state` is the
//   exception.
//
// Where it fits:
// - The four `.m` files include this header, so the compiler compares what they define with it. What a function does is
//   written above its definition there.
// - `apple.rs` and `sound.rs` repeat the declarations by hand in Rust. A test in `lib.rs` compares the two.

#pragma once
#import <Foundation/Foundation.h>
#include <stddef.h>
#include <stdint.h>

// Defined in mac.m: a macOS guest, its install and its window.
int so_mac_latest(char *url, size_t url_len, char *build, size_t build_len, char *version, size_t version_len,
                  char *err, size_t err_len);
int so_mac_identity(const char *ipsw, const char *aux, uint8_t **hw, size_t *hw_len, uint8_t **mid, size_t *mid_len,
                    uint32_t *min_cpus, uint64_t *min_memory, char *err, size_t err_len);
void so_mac_free(void *bytes);
int so_mac_configure(void *config, const uint8_t *hw, size_t hw_len, const uint8_t *mid, size_t mid_len,
                     const char *aux, int display, int input, char *err, size_t err_len);
void *so_mac_install(void *vm, const char *ipsw);
double so_mac_install_progress(void *handle, int *done, char *err, size_t err_len);
void so_mac_install_release(void *handle);
int so_mac_request_stop(void *vm, char *err, size_t err_len);
void so_mac_show(void *vm, const char *space, const char *symbol, const double light[3], const double dark[3],
                 int forgets, const char *note, int front);
void so_mac_app_run(void);
void so_mac_app_init(void);

// Defined in usb.m: the USB controller for one device.
void so_usb_configure(void *config);
void *so_usb_new(void);
void so_usb_release(void *handle);
void so_usb_forget(void *handle);
int so_usb_holds(void *handle);
void so_usb_take(void *vm, void *handle, const uint8_t *token, size_t len, void (^done)(NSError *));
void so_usb_let_go(void *vm, void *handle, void (^done)(NSError *));

// Defined in shm.m: the display memory as a device.
void *so_shm_attach(void *config, void *memory, uint64_t size, uint16_t device_id, char *err, size_t err_len);
void so_shm_map(void *handle);
int so_shm_state(void *handle, char *err, size_t err_len);
void so_shm_release(void *handle);

// Defined in sound.m: the sound card. An `element` is one buffer that the guest lent.
void *so_snd_attach(void *config, void *card, const void *device_config, size_t device_config_len);
void so_snd_release(void *handle);
size_t so_snd_readable(void *element);
size_t so_snd_writable(void *element);
int so_snd_read(void *element, void *into, size_t n);
int so_snd_write(void *element, const void *from, size_t n);
void so_snd_return(void *element);

// Defined in sound.rs and called by sound.m. The first two return whether the card's clock must run.
int so_snd_take(void *card, uint16_t queue, void *element);
int so_snd_tick(void *card);
void so_snd_reset(void *card);
// Writes the card's state for a pause into `into`, which has room for `room` bytes, and returns its
// length. Every buffer is given back to the Space first.
size_t so_snd_save(void *card, void *into, size_t room);
// Restores what so_snd_save wrote. Returns 0 if it is something else.
int so_snd_restore(void *card, const void *from, size_t len);
void so_snd_free(void *card);
