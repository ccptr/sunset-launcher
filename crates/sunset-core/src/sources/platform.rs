// SPDX-License-Identifier: GPL-2.0-or-later
//! What a platform is asked, in the launcher's terms. Adding one is a module
//! that implements [`Platform`], and a place for it in [`Online`](super::Online).

use std::collections::BTreeMap;

use jiff::Timestamp;
use sunset_net::Error;
use sunset_store::Store;
use sunset_types::{FileHash, Loader, Source, VersionId};

use super::{Found, Project, Remote, RemotePack, Search};

/// A site mods are published on. It's only asked about its own projects and
/// versions, by their ids there.
pub(super) trait Platform: Send + Sync {
    /// What its projects' keys say.
    fn source(&self) -> Source;

    /// A project's versions, for `loader` if given. Those published before
    /// `since` may be left out. `None` if there is no such project.
    fn versions(
        &self,
        project: &str,
        loader: Option<Loader>,
        since: Option<Timestamp>,
    ) -> Result<Option<Vec<Remote>>, Error>;

    /// A pack's versions that the launcher can install. `None` if there is no
    /// such project.
    fn pack_versions(&self, project: &str) -> Result<Option<Vec<RemotePack>>, Error>;

    /// `None` if there is no such project.
    fn project(&self, id: &str) -> Result<Option<Project>, Error>;

    /// Those that still exist, of any project.
    fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Remote>, Error>;

    /// Those that still exist and the launcher can install, of any pack.
    fn pack_versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<RemotePack>, Error>;

    /// The versions that files in `store` are, for those it has.
    fn versions_by_file(
        &self,
        store: &Store,
        hashes: &[FileHash],
    ) -> Result<BTreeMap<FileHash, Remote>, Error>;

    /// Its projects that match, best first.
    fn search(&self, search: &Search) -> Result<Found, Error>;
}
