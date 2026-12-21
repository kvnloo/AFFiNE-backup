//! Workspace-scoped reads for inline mentions.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::Rc,
};

use affine_store::AccountScope;
use blocksuite_editor::directory::{
    EditorMemberSummary, MentionUserState, match_exact_substring_utf16,
};

use crate::remote::{MemberPage, MemberQuery, PublicUser, PublicUserLookup, WorkspaceMembersPort};

const SEARCH_PAGE_SIZE: u32 = 16;
const SEARCH_CACHE_SIZE: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MentionScope {
    pub account: AccountScope,
    pub workspace: String,
    pub account_generation: Option<u64>,
    pub workspace_generation: u64,
    pub workspace_readonly: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct MentionScopeRef<'a> {
    pub account: &'a AccountScope,
    pub workspace: &'a str,
    pub account_generation: Option<u64>,
    pub workspace_generation: u64,
    pub workspace_readonly: bool,
}

impl MentionScope {
    fn as_ref(&self) -> MentionScopeRef<'_> {
        MentionScopeRef {
            account: &self.account,
            workspace: &self.workspace,
            account_generation: self.account_generation,
            workspace_generation: self.workspace_generation,
            workspace_readonly: self.workspace_readonly,
        }
    }
}

impl MentionScopeRef<'_> {
    pub fn to_owned(self) -> MentionScope {
        MentionScope {
            account: self.account.clone(),
            workspace: self.workspace.to_owned(),
            account_generation: self.account_generation,
            workspace_generation: self.workspace_generation,
            workspace_readonly: self.workspace_readonly,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MentionMenu {
    pub members: Vec<EditorMemberSummary>,
    pub has_more: bool,
}

#[derive(Default, PartialEq)]
struct Snapshot {
    scope: Option<(MentionScope, u64)>,
    actor: Option<PublicUser>,
    identities: BTreeMap<String, MentionUserState>,
    menus: BTreeMap<String, MentionMenu>,
}

#[derive(Clone, Default)]
pub struct MentionDirectory(Rc<RefCell<(u64, Snapshot)>>);

impl MentionDirectory {
    pub fn scope(&self) -> Option<(MentionScope, u64)> {
        self.0.borrow().1.scope.clone()
    }

    pub fn is_same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub fn revision(&self) -> u64 {
        self.0.borrow().0
    }

    pub fn identity(&self, id: &str) -> MentionUserState {
        let view = self.0.borrow();
        view.1
            .identities
            .get(id)
            .cloned()
            .or_else(|| {
                let user = view.1.actor.as_ref().filter(|user| user.id == id)?;
                Some(MentionUserState::Found {
                    name: user.name.clone().unwrap_or_default(),
                })
            })
            .unwrap_or(MentionUserState::Unknown)
    }

    pub fn menu(&self, query: &str) -> MentionMenu {
        self.0
            .borrow()
            .1
            .menus
            .get(query.trim())
            .cloned()
            .unwrap_or_default()
    }

    pub fn menu_has_more(&self, query: &str) -> bool {
        self.0
            .borrow()
            .1
            .menus
            .get(query.trim())
            .is_some_and(|menu| menu.has_more)
    }

    fn publish(&self, snapshot: Snapshot) -> bool {
        let mut view = self.0.borrow_mut();
        if view.1 == snapshot {
            return false;
        }
        view.0 = view.0.wrapping_add(1);
        view.1 = snapshot;
        true
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ReadKind {
    Identity(String),
    Menu { query: String, skip: u32 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MentionRead {
    generation: u64,
    id: u64,
    pub scope: MentionScope,
    kind: ReadKind,
}

pub enum MentionReadResult {
    Identity(PublicUserLookup),
    Menu(Option<MemberPage>),
}

impl MentionRead {
    pub async fn fetch(&self, port: Option<&mut dyn WorkspaceMembersPort>) -> MentionReadResult {
        match &self.kind {
            ReadKind::Identity(id) => {
                let result = match port {
                    Some(port) => port.public_user_by_id(&self.scope.account, id).await.ok(),
                    None => None,
                };
                MentionReadResult::Identity(result.unwrap_or(PublicUserLookup::Unknown))
            }
            ReadKind::Menu { query, skip } => {
                let result = match port {
                    Some(port) => port
                        .list_members(
                            &self.scope.account,
                            &self.scope.workspace,
                            MemberQuery {
                                skip: *skip,
                                take: if query.is_empty() {
                                    2
                                } else {
                                    SEARCH_PAGE_SIZE
                                },
                                query: (!query.is_empty()).then(|| query.clone()),
                            },
                        )
                        .await
                        .ok(),
                    None => None,
                };
                MentionReadResult::Menu(result)
            }
        }
    }
}

#[derive(Default)]
struct Search {
    pages: u32,
    requested: u32,
    skip: u32,
    stopped: bool,
    failed: bool,
    visible: MentionMenu,
}

#[derive(Default)]
pub struct MentionMembers {
    directory: MentionDirectory,
    scope: Option<MentionScope>,
    generation: u64,
    read_id: u64,
    actor: Option<PublicUser>,
    current: Option<MentionRead>,
    needed_ids: BTreeMap<String, bool>,
    identities: BTreeMap<String, MentionUserState>,
    answered: BTreeSet<String>,
    menus: BTreeMap<String, Search>,
    queries: BTreeMap<String, (u64, u64)>,
    dirty: bool,
}

impl MentionMembers {
    pub fn directory(&self) -> MentionDirectory {
        self.directory.clone()
    }

    pub fn directory_ref(&self) -> &MentionDirectory {
        &self.directory
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn sync_scope(
        &mut self,
        scope: Option<MentionScopeRef<'_>>,
        name: Option<&str>,
        avatar_url: Option<&str>,
    ) -> bool {
        if self.scope.as_ref().map(MentionScope::as_ref) == scope
            && self.actor.as_ref().is_some_and(|actor| {
                actor.name.as_deref() == name && actor.avatar_url.as_deref() == avatar_url
            }) == scope.is_some()
        {
            return false;
        }
        let actor = scope.map(|scope| PublicUser {
            id: scope.account.user_id.clone(),
            name: name.map(str::to_owned),
            avatar_url: avatar_url.map(str::to_owned),
        });
        self.set_scope(scope.map(MentionScopeRef::to_owned), actor);
        true
    }

    pub fn has_scope(&self) -> bool {
        self.scope.is_some()
    }

    pub fn set_scope(&mut self, scope: Option<MentionScope>, actor: Option<PublicUser>) {
        if self.scope != scope {
            self.dirty = true;
            self.scope = scope;
            self.generation = self.generation.wrapping_add(1);
            self.current = None;
            self.needed_ids.clear();
            self.identities.clear();
            self.answered.clear();
            self.menus.clear();
            self.queries.clear();
        }
        let actor = self.scope.as_ref().and(actor);
        if self.actor != actor {
            self.actor = actor;
            self.dirty = true;
        }
    }

    pub fn set_demand(&mut self, ids: BTreeSet<String>, queries: BTreeMap<String, u64>) {
        self.begin_demand();
        self.include_body(&ids);
        for (query, request) in &queries {
            self.include_menu(query, *request);
        }
        self.finish_demand();
    }

    pub fn begin_demand(&mut self) {
        for visible in self.needed_ids.values_mut() {
            *visible = false;
        }
        for (_, requested) in self.queries.values_mut() {
            *requested = 0;
        }
    }

    pub fn include_body(&mut self, ids: &BTreeSet<String>) {
        for id in ids {
            if let Some(visible) = self.needed_ids.get_mut(id) {
                *visible = true;
            } else {
                self.needed_ids.insert(id.clone(), true);
            }
        }
    }

    pub fn include_menu(&mut self, query: &str, request: u64) {
        if let Some((_, requested)) = self.queries.get_mut(query) {
            *requested = (*requested).max(request);
        } else {
            self.queries.insert(query.to_owned(), (0, request));
        }
    }

    pub fn finish_demand(&mut self) {
        self.needed_ids
            .retain(|_, visible| *visible && self.scope.is_some());
        self.queries
            .retain(|_, (_, requested)| *requested != 0 && self.scope.is_some());
        self.answered.retain(|id| self.needed_ids.contains_key(id));
        if self.menus.len() > SEARCH_CACHE_SIZE {
            let before = self.menus.len();
            self.menus
                .retain(|query, _| self.queries.contains_key(query));
            self.dirty |= before != self.menus.len();
        }
        for (query, (previous, requested)) in &mut self.queries {
            if *previous == *requested {
                continue;
            }
            if !self.menus.contains_key(query) {
                self.menus.insert(query.clone(), Search::default());
            }
            let Some(search) = self.menus.get_mut(query) else {
                continue;
            };
            if *previous == 0 {
                *search = Search {
                    requested: 1,
                    visible: std::mem::take(&mut search.visible),
                    ..Default::default()
                };
            } else if *requested > *previous {
                // Repeated clicks before a page completes request only that same page.
                search.requested = search.pages.saturating_add(1);
                search.failed = false;
            }
            *previous = *requested;
        }
        if self
            .current
            .as_ref()
            .is_some_and(|request| match &request.kind {
                ReadKind::Identity(id) => !self.needed_ids.contains_key(id),
                ReadKind::Menu { query, .. } => !self.queries.contains_key(query),
            })
        {
            self.dirty = true;
            self.current = None;
        }
    }

    pub fn retry_reads(&mut self) {
        self.answered.retain(|id| self.identities.contains_key(id));
        for search in self.menus.values_mut() {
            search.failed = false;
        }
    }

    pub fn has_read_work(&self) -> bool {
        let Some(scope) = self.scope.as_ref() else {
            return false;
        };
        self.current.is_none()
            && (self.queries.keys().any(|query| {
                self.menus.get(query).is_some_and(|search| {
                    !search.stopped && !search.failed && search.pages < search.requested
                })
            }) || self
                .needed_ids
                .keys()
                .any(|id| id != &scope.account.user_id && !self.answered.contains(id)))
    }

    /// A host takes the port before it takes any work.
    pub fn next_read(&mut self) -> Option<MentionRead> {
        let scope = self.scope.as_ref()?;
        if self.current.is_some() {
            return None;
        }
        let menu = self.queries.keys().find_map(|query| {
            let search = self.menus.get(query)?;
            (!search.stopped && !search.failed && search.pages < search.requested).then(|| {
                ReadKind::Menu {
                    query: query.clone(),
                    skip: search.skip,
                }
            })
        });
        let kind = menu.or_else(|| {
            self.needed_ids
                .keys()
                .find(|id| **id != scope.account.user_id && !self.answered.contains(*id))
                .map(|id| ReadKind::Identity(id.clone()))
        })?;
        self.read_id = self.read_id.wrapping_add(1);
        let read = MentionRead {
            generation: self.generation,
            id: self.read_id,
            scope: scope.clone(),
            kind,
        };
        self.dirty |= matches!(read.kind, ReadKind::Identity(_));
        self.current = Some(read.clone());
        Some(read)
    }

    pub fn complete(&mut self, read: &MentionRead, result: MentionReadResult) {
        if self.current.as_ref() != Some(read) {
            return;
        }
        self.current = None;
        self.dirty = true;
        match (&read.kind, result) {
            (ReadKind::Identity(id), MentionReadResult::Identity(value)) => {
                self.answered.insert(id.clone());
                let identity = match value {
                    PublicUserLookup::Found(user) if user.id == *id => MentionUserState::Found {
                        name: user.name.unwrap_or_default(),
                    },
                    PublicUserLookup::Removed => MentionUserState::Removed,
                    _ => return,
                };
                self.identities.insert(id.clone(), identity);
            }
            (ReadKind::Menu { query, skip }, MentionReadResult::Menu(page)) => {
                let search = self.menus.entry(query.clone()).or_default();
                if search.skip != *skip {
                    return;
                }
                let Some(page) = page else {
                    search.failed = true;
                    return;
                };
                if *skip == 0 {
                    search.visible.members.clear();
                }
                search.pages = search.pages.saturating_add(1);
                let returned = page.members.len() as u32;
                search.skip = search.skip.saturating_add(returned);
                search.stopped = query.is_empty() || !page.has_more || returned == 0;
                search.visible.has_more = !search.stopped;
                let limit = if query.is_empty() {
                    2
                } else {
                    page.members.len()
                };
                for item in page.members.into_iter().take(limit) {
                    let Some(id) = item.user_id.filter(|id| !id.trim().is_empty()) else {
                        continue;
                    };
                    let name = item.name.unwrap_or_default();
                    if (query.is_empty() && id == read.scope.account.user_id)
                        || (!query.is_empty()
                            && match_exact_substring_utf16(&name, query).is_none())
                        || search.visible.members.iter().any(|member| member.id == id)
                    {
                        continue;
                    }
                    search.visible.members.push(EditorMemberSummary {
                        id,
                        name,
                        avatar_url: item.avatar_url,
                    });
                }
            }
            _ => {}
        }
    }

    /// Publish the read-only view that the editor uses for layout.
    pub fn publish(&mut self) -> bool {
        if !std::mem::take(&mut self.dirty) {
            return false;
        }
        let mut identities = self.identities.clone();
        if let Some(MentionRead {
            kind: ReadKind::Identity(id),
            ..
        }) = &self.current
        {
            identities
                .entry(id.clone())
                .or_insert(MentionUserState::Loading);
        }
        let mut menus: BTreeMap<_, _> = self
            .menus
            .iter()
            .map(|(query, search)| (query.clone(), search.visible.clone()))
            .collect();
        if let Some(actor) = &self.actor {
            menus.entry(String::new()).or_default().members.insert(
                0,
                EditorMemberSummary {
                    id: actor.id.clone(),
                    name: actor.name.clone().unwrap_or_default(),
                    avatar_url: actor.avatar_url.clone(),
                },
            );
        }
        self.directory.publish(Snapshot {
            scope: self.scope.clone().map(|scope| (scope, self.generation)),
            actor: self.actor.clone(),
            identities,
            menus,
        })
    }
}

/// A mutation leaves the queue only when the host can send it.
#[derive(Debug)]
pub struct MentionQueue<T>(VecDeque<T>);

impl<T> Default for MentionQueue<T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<T> MentionQueue<T> {
    pub fn enqueue(&mut self, task: T) {
        self.0.push_back(task);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn front(&self) -> Option<&T> {
        self.0.front()
    }

    pub fn take(&mut self, ready: bool) -> Option<T> {
        ready.then(|| self.0.pop_front()).flatten()
    }

    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.0.retain(keep);
    }
}

#[cfg(test)]
mod tests {
    use affine_store::CanonicalOrigin;

    use super::*;
    use crate::remote::{MemberInviteStatus, WorkspaceMember, WorkspaceRole};

    fn scope(origin: &str, visit: u64) -> MentionScope {
        MentionScope {
            account: AccountScope {
                origin: CanonicalOrigin::parse(origin).unwrap(),
                user_id: "actor".into(),
            },
            workspace: "workspace".into(),
            account_generation: Some(1),
            workspace_generation: visit,
            workspace_readonly: false,
        }
    }

    fn user(id: &str, name: &str) -> PublicUser {
        PublicUser {
            id: id.into(),
            name: Some(name.into()),
            avatar_url: None,
        }
    }

    fn member(id: Option<&str>, name: &str) -> WorkspaceMember {
        WorkspaceMember {
            user_id: id.map(str::to_owned),
            email: Some("member@example.com".into()),
            name: Some(name.into()),
            avatar_url: None,
            role: WorkspaceRole::Collaborator,
            status: MemberInviteStatus::Pending,
            created_at_ms: None,
            has_password: None,
        }
    }

    fn page(rows: Vec<WorkspaceMember>, has_more: bool) -> MentionReadResult {
        MentionReadResult::Menu(Some(MemberPage {
            members: rows,
            total_count: 10,
            has_more,
        }))
    }

    #[test]
    fn account_return_drops_old_snapshot_and_rejects_old_response() {
        let mut members = MentionMembers::default();
        let ids = || BTreeSet::from(["other".to_string()]);
        let directory = members.directory();
        let a = scope("https://a.example.com", 1);
        let b = scope("https://b.example.com", 2);
        members.set_scope(Some(a.clone()), Some(user("actor", "First")));
        members.set_demand(ids(), BTreeMap::new());
        let old = members.next_read().unwrap();
        assert!(members.publish());
        assert_eq!(directory.identity("other"), MentionUserState::Loading);
        members.set_scope(Some(b), Some(user("actor", "Second")));
        let prior_revision = directory.revision();
        assert!(members.publish());
        assert!(directory.revision() > prior_revision);
        assert_eq!(directory.identity("other"), MentionUserState::Unknown);
        members.set_scope(
            Some(MentionScope {
                workspace_generation: 3,
                ..a
            }),
            Some(user("actor", "First")),
        );
        members.set_demand(ids(), BTreeMap::new());
        let new = members.next_read().unwrap();
        members.complete(&old, MentionReadResult::Identity(PublicUserLookup::Removed));
        members.complete(
            &new,
            MentionReadResult::Identity(PublicUserLookup::Found(user("other", ""))),
        );
        members.publish();
        assert_eq!(
            directory.identity("other"),
            MentionUserState::Found {
                name: String::new()
            }
        );
        members.set_scope(None, None);
        members.publish();
        assert_eq!(directory.identity("other"), MentionUserState::Unknown);
        assert_eq!(directory.identity("actor"), MentionUserState::Unknown);
    }

    #[test]
    fn search_skips_raw_rows_discards_stale_queries_and_has_separate_identities() {
        let mut members = MentionMembers::default();
        let directory = members.directory();
        members.set_scope(
            Some(scope("https://a.example.com", 1)),
            Some(user("actor", "My name")),
        );
        let search = |query: &str| BTreeMap::from([(query.into(), 2)]);
        members.set_demand(BTreeSet::new(), search(""));
        let empty = members.next_read().unwrap();
        members.complete(
            &empty,
            page(
                vec![member(Some("actor"), "Self"), member(None, "Invite")],
                true,
            ),
        );
        members.publish();
        assert_eq!(
            directory
                .menu("")
                .members
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["actor"]
        );
        assert!(members.next_read().is_none());
        members.set_demand(BTreeSet::new(), search("Anne"));
        let old = members.next_read().unwrap();
        members.set_demand(BTreeSet::new(), search("Jo"));
        let first = members.next_read().unwrap();
        members.complete(&old, page(vec![member(Some("anne"), "Anne")], false));
        members.complete(
            &first,
            page(
                vec![
                    member(Some("joe"), "Joe"),
                    member(Some("joe"), "Joe"),
                    member(None, "Joan"),
                ],
                true,
            ),
        );
        members.set_demand(BTreeSet::new(), BTreeMap::from([("Jo".into(), 3)]));
        let next = members.next_read().unwrap();
        assert_eq!(
            next.kind,
            ReadKind::Menu {
                query: "Jo".into(),
                skip: 3
            }
        );
        members.complete(&next, page(Vec::new(), true));
        members.publish();
        assert_eq!(directory.menu("Jo").members.len(), 1);
        assert!(directory.menu("Anne").members.is_empty());
        assert!(!directory.menu("Jo").has_more);
        assert_eq!(directory.identity("joe"), MentionUserState::Unknown);
        assert!(members.next_read().is_none());
    }

    #[test]
    fn search_retries_the_failed_offset_and_coalesces_clicks_while_in_flight() {
        let mut members = MentionMembers::default();
        let directory = members.directory();
        members.set_scope(Some(scope("https://a.example.com", 1)), None);
        let demand = |members: &mut MentionMembers, request| {
            members.set_demand(BTreeSet::new(), BTreeMap::from([("Lin".into(), request)]));
        };
        demand(&mut members, 1);
        let first = members.next_read().unwrap();
        members.complete(
            &first,
            MentionReadResult::Menu(Some(MemberPage {
                members: (0..16)
                    .map(|n| member(Some(&format!("m{n}")), "Lin"))
                    .collect(),
                total_count: 1000,
                has_more: true,
            })),
        );
        assert!(members.publish());
        assert!(directory.menu_has_more("Lin"));
        assert_eq!(directory.menu("Lin").members.len(), 16);
        demand(&mut members, 2);
        let failed = members.next_read().unwrap();
        members.complete(&failed, MentionReadResult::Menu(None));
        assert!(!members.publish());
        assert!(directory.menu_has_more("Lin"));
        assert_eq!(directory.menu("Lin").members.len(), 16);
        assert!(members.next_read().is_none());

        demand(&mut members, 3);
        let retry = members.next_read().unwrap();
        assert_eq!(
            retry.kind,
            ReadKind::Menu {
                query: "Lin".into(),
                skip: 16
            }
        );
        demand(&mut members, 4);
        demand(&mut members, 5);
        assert!(members.next_read().is_none());
        members.complete(&retry, page(vec![member(Some("last"), "Lin")], true));
        assert!(members.publish());
        assert_eq!(directory.menu("Lin").members.len(), 17);
        assert!(members.next_read().is_none());
        demand(&mut members, 6);
        let tail = members.next_read().unwrap();
        assert_eq!(
            tail.kind,
            ReadKind::Menu {
                query: "Lin".into(),
                skip: 17
            }
        );
        members.complete(&tail, page(Vec::new(), false));
        assert!(members.publish());
        assert!(!directory.menu_has_more("Lin"));
        let revision = directory.revision();
        demand(&mut members, 6);
        assert!(!members.publish());
        assert_eq!(directory.revision(), revision);
    }

    #[test]
    fn identity_failure_leaves_loading_and_can_retry_after_reconnect() {
        let mut members = MentionMembers::default();
        let directory = members.directory();
        members.set_scope(Some(scope("https://a.example.com", 1)), None);
        members.set_demand(BTreeSet::from(["other".into()]), BTreeMap::new());
        let read = members.next_read().unwrap();
        members.publish();
        assert_eq!(directory.identity("other"), MentionUserState::Loading);
        members.complete(
            &read,
            MentionReadResult::Identity(PublicUserLookup::Unknown),
        );
        members.publish();
        assert_eq!(directory.identity("other"), MentionUserState::Unknown);
        assert!(members.next_read().is_none());
        members.retry_reads();
        let retry = members.next_read().unwrap();
        members.complete(
            &retry,
            MentionReadResult::Identity(PublicUserLookup::Removed),
        );
        members.publish();
        assert_eq!(directory.identity("other"), MentionUserState::Removed);
    }

    #[test]
    fn busy_port_keeps_both_insertions_and_each_send_leaves_the_queue_once() {
        let mut queue = MentionQueue::default();
        queue.enqueue("first");
        assert_eq!(queue.take(false), None);
        queue.enqueue("second");
        assert_eq!(queue.take(false), None);
        assert_eq!(queue.take(true), Some("first"));
        assert_eq!(queue.take(false), None);
        assert_eq!(queue.take(true), Some("second"));
        assert_eq!(queue.take(true), None);
    }
}
