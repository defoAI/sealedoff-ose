// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the templates that Spaces are built on, and builds new versions of them.
//!
//! A template is a recipe (the signed base it is built from, the packages and the kits it holds)
//! and the versions built from it. Every Space is built on one template. Its root disk is the
//! template's current version under a layer that is thrown away at every start, so a new version
//! reaches a Space at its next start.
//!
//! A version is one image, named after its hash and never changed once written. Templates share
//! images: a duplicate points at the same one, and an image is deleted only when no template's
//! current or previous version names it.
//!
//! How it works:
//! 1. [`crate::SpaceManager::prepare_build`] takes what a build needs, while the engine's lock is held.
//! 2. [`BuildJob::run`] works without the lock, because installing takes minutes. It boots the
//!    version in a builder VM, where the image's own package manager changes it; apk checks each
//!    package against the distribution's keys in the signed base.
//! 3. [`crate::SpaceManager::commit_build`] records the new version, with the lock held again.
//!
//! The files beside this one:
//! - `model.rs`: what is stored about a template, and what the screen is told.
//! - `stock.rs`: the templates SealedOff brings.
//! - `store.rs`: the record and the images on disk.
//! - `manage.rs`: what the user does with templates: name, duplicate, undo, delete.
//! - `due.rs`: which templates wait for a build or an update.
//! - `prepare.rs`, `build.rs`, `image.rs`, `commit.rs`: a build before, while and after it runs,
//!   and the image it writes.
//! - `reach.rs`: what a builder VM reaches on the internet.
//! - `catalog.rs`: the list of apps that can be installed, fetched in a VM of its own.
//! - `tools.rs`: packages without a window, found and added.
//! - `data.rs`, `data/copy.rs`: templates that hold a Space's data.
//! - `kit_tests.rs`: tests of kits from the request to the finished version.
//!
//! Where it fits:
//! - The app runs builds as jobs (`crates/host/src/jobs.rs`) and shows the templates
//!   (`crates/host/src/engine/templates.rs`). `start.rs` boots a Space from its template's
//!   current version.

mod build;
mod catalog;
mod commit;
pub mod data;
mod due;
mod image;
#[cfg(test)]
mod kit_tests;
mod manage;
mod model;
mod prepare;
mod reach;
mod stock;
mod store;
mod tools;

pub use build::{BuildJob, Built, BUILDER_CPUS, BUILDER_MB, BUILD_NEEDS, BUILD_STOPS_BELOW};
pub use catalog::{Catalog, CatalogJob, CatalogProgress, CatalogStatus};
pub use model::{
    Asks, BuildRequest, Change, FailedCode, Hold, State, Template, TemplateInfo, Version, Why,
};
#[cfg(any(test, feature = "dev-keys"))]
pub use reach::use_dev_mirror;
pub use reach::REPOSITORIES;
pub use sealedoff_protocol::{AppIcon, CatalogEntry, InstalledApp, ToolEntry, DEV_MIRROR_NAME};
pub use stock::{
    default_apps, is_appliance_template, is_dev_app, stock, stock_color, stock_symbol, Stock,
    APPLIANCE_STOCK, BASE, EMPTY_TEMPLATE, EVERYDAY_TEMPLATE, PASSWORDS_TEMPLATE, STOCK,
};
pub use tools::{tool_of, TOOL};

pub(crate) use build::step;
pub(crate) use model::MAX_CHANGES;
use {
    build::build_steps,
    image::flatten,
    model::{short_hash, sorted, MAX_APPS_SINCE},
    reach::{give_internet, TRANSLATIONS},
    stock::with_companions,
};
