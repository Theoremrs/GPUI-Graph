//! Universal Search palette and docked left panel (§2, §4 focus, §5, Tests E & H).
//!
//! Uses a real native GPUI Kit `InputState`, coalesced cancellable background search scoped
//! strictly before ranking, `v_virtual_list` results, scope chips with removal, Pin/Unpin and
//! compact overlay preserving query/results/highlighted `ScopedKey`, live target validation and
//! revocation, and real Compute search without dispatching any job.

#[path = "palette/compute.rs"]
pub(crate) mod compute;

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui_graph_canvas::CanvasPalette;
use gpui_graph_history::navigation::parse_commit_oid;
use gpui_graph_history::search::{
    ActivationOutcome, AllowedScopes, ProviderStatus, ScopeChip, ScopedKey, SearchDestination,
    SearchEngine, SearchHit, SearchKind, SearchOverallStatus, SearchProvider, SearchRequest,
    SearchSession,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, VirtualListScrollHandle, h_flex, v_flex,
    v_virtual_list,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, FontWeight,
    Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _,
    Pixels, Role, ScrollStrategy, SharedString, Size, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, prelude::FluentBuilder as _, px, relative, rems, size,
};

use super::FleetApp;
use crate::look::{machine_icon, plate, strained};
use crate::telemetry::Fleet;

/// Maximum hits requested per provider batch.
const SEARCH_LIMIT: usize = 80;
/// Row height in rems for virtualized search results (scales cleanly with `window.rem_size()`).
const HIT_ROW_HEIGHT_REMS: f32 = 3.25;
/// Prompt placeholder from §5.
const SEARCH_PLACEHOLDER: &str = "Search commits, decisions, files, machines and runs";

/// Window-owned state for Universal Search (transient palette & docked left panel share state).
pub(crate) struct Palette {
    input: Entity<InputState>,
    focus_handle: FocusHandle,
    return_focus: Option<FocusHandle>,
    scroll_handle: VirtualListScrollHandle,
    engine: SearchEngine,
    providers: Vec<Arc<dyn SearchProvider>>,
    extra_providers: Vec<(Arc<dyn SearchProvider>, bool)>,
    session: SearchSession,
    active_request: Option<SearchRequest>,
    search_task: Option<Task<()>>,
    last_query_synced: String,
    indexed_once: bool,
    last_docked: bool,
    stale_notice: Option<String>,
    last_opaque: Option<SearchDestination>,
    row_sizes_cache: (usize, Pixels, Rc<Vec<Size<Pixels>>>),
    pending_scroll_ix: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl Palette {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<FleetApp>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(SEARCH_PLACEHOLDER));
        let focus_handle = cx.focus_handle();

        let input_sub = cx.subscribe_in(
            &input,
            window,
            |app, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let current = app.palette.input.read(cx).value().to_string();
                    if current == app.palette.last_query_synced {
                        return;
                    }
                    app.palette.last_query_synced = current.clone();
                    app.start_palette_search(&current, cx);
                }
                InputEvent::PressEnter { .. } => {
                    if app.palette.visible() {
                        app.commit_palette_activation(None, window, cx);
                    }
                }
                InputEvent::Focus | InputEvent::Blur => {}
            },
        );

        Self {
            input,
            focus_handle,
            return_focus: None,
            scroll_handle: VirtualListScrollHandle::new(),
            engine: SearchEngine::new(),
            providers: Vec::new(),
            extra_providers: Vec::new(),
            session: SearchSession::new(AllowedScopes::default()),
            active_request: None,
            search_task: None,
            last_query_synced: String::new(),
            indexed_once: false,
            last_docked: false,
            stale_notice: None,
            last_opaque: None,
            row_sizes_cache: (0, px(0.0), Rc::new(Vec::new())),
            pending_scroll_ix: None,
            _subscriptions: vec![input_sub],
        }
    }

    pub(crate) fn visible(&self) -> bool {
        self.session.is_open()
    }

    pub(crate) fn pinned(&self) -> bool {
        self.session.pinned()
    }

    pub(crate) fn focused(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.contains_focused(window, cx)
            || self.input.focus_handle(cx).is_focused(window)
    }

    pub(crate) fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub(crate) fn hit_keys(&self) -> Vec<String> {
        self.session
            .hits()
            .iter()
            .map(|hit| hit.scoped_key.key.clone())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn hit_scoped_keys(&self) -> Vec<ScopedKey> {
        self.session
            .hits()
            .iter()
            .map(|hit| hit.scoped_key.clone())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn highlighted_key(&self) -> Option<String> {
        self.session.highlighted().map(|k| k.key.clone())
    }

    #[cfg(test)]
    pub(crate) fn highlighted_scoped_key(&self) -> Option<ScopedKey> {
        self.session.highlighted().cloned()
    }

    pub(crate) fn is_ambiguous(&self) -> bool {
        self.session.is_ambiguous()
    }

    pub(crate) fn status(&self) -> SearchOverallStatus {
        self.session.status()
    }

    #[cfg(test)]
    pub(crate) fn scope_chips(&self) -> &[ScopeChip] {
        &self.session.query().chips
    }

    #[cfg(test)]
    pub(crate) fn stale_notice(&self) -> Option<&str> {
        self.stale_notice.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.session.generation()
    }

    #[cfg(test)]
    pub(crate) fn last_opaque_activation(&self) -> Option<&SearchDestination> {
        self.last_opaque.as_ref()
    }

    /// Registers or replaces an additional host or test `SearchProvider` (e.g. incremental local
    /// path index, `test-documents`, or `test-collision`) without modifying the search engine.
    pub(crate) fn register_extra_provider(
        &mut self,
        provider: Arc<dyn SearchProvider>,
        allowed: bool,
    ) {
        let provider_id = provider.id().to_owned();
        let source_id = provider.source().id.clone();
        self.extra_providers
            .retain(|(existing, _)| existing.id() != provider_id);
        self.extra_providers.push((Arc::clone(&provider), allowed));
        self.engine.register(Arc::clone(&provider));
        self.providers.retain(|p| p.id() != provider_id);
        self.providers.push(provider);
        if allowed {
            self.session.allow_source(source_id);
        } else {
            self.session.revoke_source(&source_id);
        }
        if let Some(req) = self.active_request.take() {
            req.cancel.cancel();
        }
        self.search_task = None;
    }

    /// Unregisters an extra provider by ID and cancels any superseded in-flight search so stale
    /// hits from the removed provider cannot apply.
    pub(crate) fn unregister_extra_provider(&mut self, provider_id: &str) -> bool {
        let before = self.extra_providers.len();
        self.extra_providers.retain(|(p, _)| p.id() != provider_id);
        self.providers.retain(|p| p.id() != provider_id);
        let removed_engine = self.engine.unregister(provider_id);
        if self.extra_providers.len() != before || removed_engine {
            if let Some(req) = self.active_request.take() {
                req.cancel.cancel();
            }
            self.search_task = None;
            true
        } else {
            false
        }
    }

    /// Immediately revokes `source_id`, purging its hits, counts, coverage, and highlights.
    pub(crate) fn revoke_source(&mut self, source_id: &str) {
        if let Some(req) = self.active_request.take() {
            req.cancel.cancel();
        }
        self.search_task = None;
        self.session.revoke_source(source_id);
        self.engine.unregister_source(source_id);
        self.providers.retain(|p| p.source().id != source_id);
        for (provider, allowed) in &mut self.extra_providers {
            if provider.source().id == source_id {
                *allowed = false;
            }
        }
    }

    fn sync_highlight_scroll(&mut self) {
        self.pending_scroll_ix = self.session.highlighted_index();
    }

    fn row_sizes(&mut self, rem_size: Pixels) -> Rc<Vec<Size<Pixels>>> {
        let count = self.session.hits().len();
        if self.row_sizes_cache.0 == count && self.row_sizes_cache.1 == rem_size {
            return Rc::clone(&self.row_sizes_cache.2);
        }
        let row_h = px(HIT_ROW_HEIGHT_REMS * f32::from(rem_size));
        let sizes = Rc::new(vec![size(px(0.0), row_h); count]);
        self.row_sizes_cache = (count, rem_size, Rc::clone(&sizes));
        sizes
    }

    fn is_composing(&self, cx: &App) -> bool {
        self.input.read(cx).is_composing()
    }
}

impl FleetApp {
    /// Opens Universal Search (`⌘K` or toolbar button), captures return focus, ensures providers
    /// are fresh, and focuses the native search input.
    pub(crate) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.palette.visible() {
            let prior = window.focused(cx);
            let is_self_focus = prior.as_ref().is_some_and(|handle| {
                *handle == self.palette.focus_handle
                    || *handle == self.palette.input.focus_handle(cx)
            });
            if !is_self_focus {
                self.palette.return_focus = prior;
            }
        }
        if !self.palette.indexed_once {
            self.refresh_search(cx);
        }
        self.palette.stale_notice = None;
        self.palette.session.open();
        let current_query = self.palette.query(cx);
        self.palette.last_query_synced = current_query.clone();
        if !current_query.is_empty() && self.palette.session.hits().is_empty() {
            self.start_palette_search(&current_query, cx);
        }
        self.palette
            .input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Dismisses the search surface on Escape without moving the graph, restoring focus to the
    /// initiating control (§4, §5.6). Returns `true` if Escape was handled.
    pub(crate) fn dismiss_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.palette.visible() {
            return false;
        }
        if self.palette.pinned() && self.palette.last_docked {
            if !self.palette.focused(window, cx) {
                return false;
            }
            self.palette.search_task = None;
            self.palette.active_request = None;
            self.palette.stale_notice = None;
            self.restore_search_return_focus(window, cx);
            cx.notify();
            return true;
        }

        // Transient palette or compact overlay: close while preserving the pinned preference
        // (`cancel()` and `close()` both keep `session.pinned()` untouched; never call
        // `set_pinned(true)` after `close()` because `set_pinned(true)` reopens the session).
        if let Some(req) = self.palette.active_request.take() {
            req.cancel.cancel();
        }
        self.palette.search_task = None;
        self.palette.stale_notice = None;
        self.palette.session.cancel();
        self.palette.session.close();
        self.restore_search_return_focus(window, cx);
        cx.notify();
        true
    }

    /// Immediately invalidates stale search state and rebuilds authorized Compute, Git, Evidence,
    /// and extra providers whenever sources or Compute data change (§5, Test H).
    pub(crate) fn refresh_search(&mut self, cx: &mut Context<Self>) {
        self.palette.indexed_once = true;
        self.palette.search_task = None;
        self.palette.active_request = None;
        self.palette.stale_notice = None;

        let fleet = self.host.read(cx).fleet.clone();
        let compute_desc = compute::compute_source_descriptor(&fleet);
        let compute_source_id = compute_desc.id;
        let compute_provider = compute::build_compute_provider(&fleet);

        let git_providers =
            compute::build_git_providers(&self.git.sources, &self.git.revoked_sources);

        let mut engine = SearchEngine::new();
        let mut providers: Vec<Arc<dyn SearchProvider>> = Vec::new();
        let mut allowed_sources: BTreeSet<String> = BTreeSet::new();

        // Register real Compute provider unless explicitly revoked or deferred (e.g. CLI `--git`
        // opening a private repository before the user explicitly visits Compute, §5).
        let exclude_sample_compute =
            self.git.defer_sample_compute && compute_source_id == compute::SAMPLE_COMPUTE_SOURCE_ID;
        if !exclude_sample_compute && !self.git.revoked_sources.contains(&compute_source_id) {
            engine.register(Arc::clone(&compute_provider));
            providers.push(compute_provider);
            allowed_sources.insert(compute_source_id.clone());
        }

        // Register all authorized Git and Evidence providers.
        for (source_id, provider) in git_providers {
            engine.register(Arc::clone(&provider));
            providers.push(provider);
            allowed_sources.insert(source_id);
        }

        // Preserve any registered extra/test providers that remain authorized.
        for (provider, allowed) in &self.palette.extra_providers {
            let sid = provider.source().id.clone();
            if *allowed && !self.git.revoked_sources.contains(&sid) {
                engine.register(Arc::clone(provider));
                providers.push(Arc::clone(provider));
                allowed_sources.insert(sid);
            }
        }

        // Purge any previously allowed source that is no longer authorized (revoked or closed).
        let stale_sources: Vec<String> = self
            .palette
            .session
            .allowed()
            .sources
            .iter()
            .filter(|sid| !allowed_sources.contains(*sid))
            .cloned()
            .collect();
        for sid in stale_sources {
            self.palette.session.revoke_source(&sid);
        }
        for sid in &self.git.revoked_sources {
            self.palette.session.revoke_source(sid);
        }
        for sid in &allowed_sources {
            self.palette.session.allow_source(sid.clone());
        }

        // Tie-break toward the active feature's current source without suppressing ambiguity.
        let current_source = if self.git.active {
            self.git
                .source()
                .filter(|snap| !compute::is_snapshot_revoked(snap, &self.git.revoked_sources))
                .map(compute::git_source_id_for_snapshot)
                .filter(|sid| allowed_sources.contains(sid))
        } else {
            allowed_sources
                .contains(&compute_source_id)
                .then_some(compute_source_id)
        };
        self.palette.session.set_current_source(current_source);

        self.palette.engine = engine;
        self.palette.providers = providers;

        // Re-run active query immediately so visible hits reflect replay, refresh, or revocation.
        // If hidden, clear any stale cached hits so revoked sources never linger in memory.
        let active_query = self.palette.query(cx);
        if self.palette.visible() && !active_query.is_empty() {
            self.start_palette_search(&active_query, cx);
        } else {
            self.palette
                .session
                .start_query("", std::iter::empty::<String>(), SEARCH_LIMIT);
            cx.notify();
        }
    }

    /// Toggles pinned state while preserving query, results, highlighted `ScopedKey`, and focus.
    pub(crate) fn toggle_search_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette.session.toggle_pinned();
        self.palette
            .input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Starts a coalesced, cancellable background search scoped strictly to authorized providers
    /// before any counting, ranking, or caching (§5.5, §5.6).
    fn start_palette_search(&mut self, raw_query: &str, cx: &mut Context<Self>) {
        if !self.palette.indexed_once {
            self.refresh_search(cx);
        }
        self.palette.stale_notice = None;
        self.palette.search_task = None;

        let allowed_sources = self
            .palette
            .engine
            .allowed_provider_sources(self.palette.session.allowed());
        let request = self.palette.session.start_query_with_sources(
            raw_query,
            allowed_sources.clone(),
            SEARCH_LIMIT,
        );

        if request.query.is_empty() {
            self.palette.active_request = None;
            self.palette.pending_scroll_ix = None;
            cx.notify();
            return;
        }

        let allowed_set: BTreeSet<&str> = allowed_sources
            .iter()
            .map(|(pid, _)| pid.as_str())
            .collect();
        let providers: Vec<Arc<dyn SearchProvider>> = self
            .palette
            .providers
            .iter()
            .filter(|p| allowed_set.contains(p.id()))
            .cloned()
            .collect();

        if providers.is_empty() {
            self.palette.active_request = None;
            cx.notify();
            return;
        }

        self.palette.active_request = Some(request.clone());
        let generation = request.generation;

        // Spawn coalesced, cancellable background execution: dropping `search_task` or cancelling
        // `request.cancel` aborts superseded generations cleanly.
        let task = cx.spawn(async move |this, cx| {
            for provider in providers {
                if request.cancel.is_cancelled() {
                    return;
                }
                let req_clone = request.clone();
                let batch = cx
                    .background_spawn(async move { provider.search(&req_clone) })
                    .await;
                if request.cancel.is_cancelled() {
                    return;
                }
                let still_live = this
                    .update(cx, |app, cx| {
                        if app.palette.session.generation() != generation {
                            return false;
                        }
                        if app.palette.session.apply_batch(batch) {
                            app.palette.sync_highlight_scroll();
                            if !app.palette.session.is_in_flight() {
                                app.palette.active_request = None;
                            }
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !still_live {
                    return;
                }
            }
        });
        self.palette.search_task = Some(task);
        cx.notify();
    }

    /// Synchronously finishes any remaining authorized providers for the active generation when
    /// the user commits Return faster than background delivery.
    fn settle_active_search(&mut self) {
        let Some(request) = self.palette.active_request.clone() else {
            return;
        };
        if request.cancel.is_cancelled()
            || !self.palette.session.is_in_flight()
            || self.palette.session.generation() != request.generation
        {
            return;
        }
        let allowed_ids = self.palette.engine.allowed_provider_ids(&request.allowed);
        let allowed_set: BTreeSet<&str> = allowed_ids.iter().map(String::as_str).collect();
        for provider in &self.palette.providers {
            if !allowed_set.contains(provider.id()) {
                continue;
            }
            let pending = matches!(
                self.palette.session.coverage().get(provider.id()),
                None | Some(ProviderStatus::Pending)
            );
            if pending {
                let batch = provider.search(&request);
                self.palette.session.apply_batch(batch);
            }
        }
        self.palette.search_task = None;
        self.palette.active_request = None;
        self.palette.sync_highlight_scroll();
    }

    fn move_palette_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.palette.session.is_in_flight() {
            self.settle_active_search();
        }
        if self.palette.session.move_highlight(delta).is_some() {
            self.palette.stale_notice = None;
            self.palette.sync_highlight_scroll();
            cx.notify();
        }
    }

    fn remove_scope_chip(&mut self, chip: &ScopeChip, window: &mut Window, cx: &mut Context<Self>) {
        let next_query = self.palette.session.clear_chip(chip);
        self.palette.last_query_synced = next_query.clone();
        self.palette.input.update(cx, |input, cx| {
            input.set_value(next_query.clone(), window, cx);
            input.focus(window, cx);
        });
        self.start_palette_search(&next_query, cx);
    }

    /// Commits Return or row click after validating authorization, ambiguity, and live target
    /// existence (§5.3, §5.6). Never dispatches a job and never mutates view on stale/ambiguous.
    fn commit_palette_activation(
        &mut self,
        clicked: Option<&ScopedKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.session.is_in_flight() {
            self.settle_active_search();
        }

        let outcome = self
            .palette
            .session
            .commit_activation(&self.palette.engine, clicked);

        match outcome {
            ActivationOutcome::Activated {
                destination,
                close_palette,
                ..
            } => {
                if let Err(reason) = self.validate_live_destination(&destination, cx) {
                    self.palette.stale_notice = Some(reason);
                    cx.notify();
                    return;
                }

                let jumped = match &destination {
                    SearchDestination::GitCommit {
                        snapshot_id, key, ..
                    } => self.jump(snapshot_id, key, None, window, cx),
                    SearchDestination::GitRef {
                        snapshot_id,
                        target_key,
                        ..
                    } => self.jump(snapshot_id, target_key, None, window, cx),
                    SearchDestination::GitPath {
                        snapshot_id,
                        path,
                        revision_key,
                        ..
                    } => self.jump(snapshot_id, revision_key, Some(path), window, cx),
                    SearchDestination::Evidence {
                        snapshot_id, key, ..
                    } => self.jump(snapshot_id, key, None, window, cx),
                    SearchDestination::Compute { key, .. } => {
                        self.open_compute_hit(key, window, cx)
                    }
                    SearchDestination::Opaque { .. } => {
                        self.palette.last_opaque = Some(destination.clone());
                        true
                    }
                };

                if !jumped {
                    self.palette.stale_notice = Some(
                        "Target is no longer available in the current source. Refresh search to update."
                            .to_owned(),
                    );
                    cx.notify();
                    return;
                }

                self.palette.stale_notice = None;
                if close_palette {
                    self.palette.search_task = None;
                    self.palette.active_request = None;
                    self.palette.return_focus = None;
                    self.palette.session.close();
                }
                cx.notify();
            }
            ActivationOutcome::Ambiguous { .. } => {
                // Keep palette open; UI renders the explicit-choice prompt.
                self.palette.stale_notice = None;
                cx.notify();
            }
            ActivationOutcome::Stale { reason, .. } => {
                self.palette.stale_notice = Some(reason);
                cx.notify();
            }
            ActivationOutcome::Denied => {
                self.palette.stale_notice =
                    Some("Access to this source has been revoked.".to_owned());
                cx.notify();
            }
            ActivationOutcome::Empty => {}
        }
    }

    /// Re-verifies live authorization and target existence right before navigating (§5.6).
    fn validate_live_destination(
        &self,
        destination: &SearchDestination,
        cx: &App,
    ) -> Result<(), String> {
        match destination {
            SearchDestination::GitCommit {
                source_id,
                snapshot_id,
                key,
                oid,
            } => {
                let snap = self.live_authorized_snapshot(source_id, snapshot_id)?;
                let raw_oid = parse_commit_oid(key).unwrap_or(oid.as_str());
                if snap.commit(raw_oid).is_none() {
                    return Err(format!(
                        "Commit {} is no longer in {}. Refresh to update.",
                        &raw_oid[..raw_oid.len().min(7)],
                        snap.title
                    ));
                }
                Ok(())
            }
            SearchDestination::GitRef {
                source_id,
                snapshot_id,
                target_key,
                target_oid,
                ..
            } => {
                let snap = self.live_authorized_snapshot(source_id, snapshot_id)?;
                let raw_oid = parse_commit_oid(target_key).unwrap_or(target_oid.as_str());
                if snap.commit(raw_oid).is_none() {
                    return Err(
                        "Ref target is no longer in current history. Refresh to update.".to_owned(),
                    );
                }
                Ok(())
            }
            SearchDestination::GitPath {
                source_id,
                snapshot_id,
                revision_key,
                ..
            } => {
                let snap = self.live_authorized_snapshot(source_id, snapshot_id)?;
                let raw_oid = parse_commit_oid(revision_key).unwrap_or(revision_key.as_str());
                if snap.commit(raw_oid).is_none() {
                    return Err(
                        "File revision is no longer in current history. Refresh to update."
                            .to_owned(),
                    );
                }
                Ok(())
            }
            SearchDestination::Evidence {
                source_id,
                snapshot_id,
                key,
                ..
            } => {
                let snap = self.live_authorized_snapshot(source_id, snapshot_id)?;
                if snap.record(key).is_none() && snap.passage(key).is_none() {
                    return Err(format!(
                        "Record {key} is no longer in {}. Refresh to update.",
                        snap.title
                    ));
                }
                Ok(())
            }
            SearchDestination::Compute { source_id, key } => {
                if self.git.revoked_sources.contains(source_id) {
                    return Err("Compute source is no longer authorized.".to_owned());
                }
                let fleet = &self.host.read(cx).fleet;
                if !compute::compute_hit_exists(fleet, key) {
                    return Err(
                        "Compute item is no longer present. Refresh search to update.".to_owned(),
                    );
                }
                Ok(())
            }
            SearchDestination::Opaque { source_id, .. } => {
                if self.git.revoked_sources.contains(source_id)
                    || !self.palette.session.allowed().is_source_allowed(source_id)
                {
                    return Err("Target source is no longer authorized.".to_owned());
                }
                Ok(())
            }
        }
    }

    fn live_authorized_snapshot(
        &self,
        source_id: &str,
        snapshot_id: &str,
    ) -> Result<&gpui_graph_history::model::Snapshot, String> {
        if self.git.revoked_sources.contains(source_id)
            || self.git.revoked_sources.contains(snapshot_id)
        {
            return Err("Access to this source has been revoked.".to_owned());
        }
        let Some(snap) = self
            .git
            .sources
            .iter()
            .find(|s| s.id == snapshot_id || s.case_id.as_deref() == Some(snapshot_id))
        else {
            return Err("Source snapshot is no longer open. Refresh search to update.".to_owned());
        };
        if compute::is_snapshot_revoked(snap, &self.git.revoked_sources) {
            return Err("Access to this source has been revoked.".to_owned());
        }
        Ok(snap.as_ref())
    }

    fn restore_search_return_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.palette.return_focus.take() {
            window.focus(&handle, cx);
        } else {
            self.recover_focus(window, cx);
        }
    }

    fn handle_palette_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.is_composing(cx) {
            return;
        }
        let mods = &event.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform || mods.function || mods.shift {
            return;
        }
        match event.keystroke.key.as_str() {
            "up" => {
                self.move_palette_highlight(-1, cx);
                cx.stop_propagation();
            }
            "down" => {
                self.move_palette_highlight(1, cx);
                cx.stop_propagation();
            }
            "escape" => {
                if self.dismiss_search(window, cx) {
                    cx.stop_propagation();
                }
            }
            "enter" => {
                // Handle Return directly when the search input or results container holds focus
                // (never when a Pin/Close/Chip button is focused), so activation is immediate and
                // does not leak to ancestor handlers.
                if self.palette.input.focus_handle(cx).is_focused(window)
                    || self.palette.focus_handle.is_focused(window)
                {
                    self.commit_palette_activation(None, window, cx);
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    /// Renders the Universal Search surface for either Shell's 280-unit left dock (`docked == true`)
    /// or its absolute overlay layer (`docked == false`).
    pub(crate) fn search_panel(
        &mut self,
        docked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.palette.last_docked = docked;
        if let Some(ix) = self.palette.pending_scroll_ix.take() {
            self.palette
                .scroll_handle
                .scroll_to_item(ix, ScrollStrategy::Nearest);
        }

        let compact_viewport = f32::from(window.viewport_size().width) < 1100.0;
        let card = self.render_palette_surface(docked, compact_viewport, window, cx);

        if docked {
            return card;
        }

        let pinned_compact = self.palette.pinned();
        // Overlay layer over body: absolute inset_0 over Shell's relative body container;
        // transparent backdrop dismisses transient palette on click.
        div()
            .id("search-overlay-backdrop")
            .test_support()
            .absolute()
            .inset_0()
            .flex()
            .when(pinned_compact || compact_viewport, |layer| {
                layer.justify_start().items_start().p(rems(0.5))
            })
            .when(!pinned_compact && !compact_viewport, |layer| {
                layer
                    .justify_center()
                    .items_start()
                    .pt(rems(1.5))
                    .px(rems(1.0))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|app, _, window, cx| {
                    app.dismiss_search(window, cx);
                }),
            )
            .child(
                div()
                    .when(pinned_compact || compact_viewport, |box_el| {
                        box_el
                            .w(rems(19.5))
                            .max_w(relative(0.92))
                            .h(relative(0.92))
                            .max_h(rems(34.0))
                    })
                    .when(!pinned_compact && !compact_viewport, |box_el| {
                        box_el.w(rems(32.0)).max_w(relative(0.9)).max_h(rems(28.0))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(card),
            )
            .into_any_element()
    }

    fn render_palette_surface(
        &mut self,
        docked: bool,
        compact_viewport: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();
        let bg = if docked {
            theme.background
        } else {
            theme.popover
        };
        let fg = if docked {
            theme.foreground
        } else {
            theme.popover_foreground
        };
        let border = theme.border;
        let radius = theme.radius_lg;
        let pinned = self.palette.pinned();
        let chips = self.palette.session.query().chips.clone();
        let ambiguous = self.palette.session.is_ambiguous();
        let stale_notice = self.palette.stale_notice.clone();
        let status = self.palette.session.status();
        let hit_count = self.palette.session.hits().len();
        let query_empty = self.palette.session.query().is_empty();

        let rem_size = window.rem_size();
        let row_sizes = self.palette.row_sizes(rem_size);
        let scroll_handle = self.palette.scroll_handle.clone();

        // Precompute bare-key frequency so stable row IDs stay unique even if two distinct sources
        // share the same bare key (e.g. a local clone and the Zed example with the same commit).
        let mut bare_key_counts: BTreeMap<String, usize> = BTreeMap::new();
        for hit in self.palette.session.hits() {
            *bare_key_counts
                .entry(hit.scoped_key.key.clone())
                .or_default() += 1;
        }
        let bare_key_counts = Arc::new(bare_key_counts);

        let body: AnyElement = if query_empty && hit_count == 0 {
            self.render_idle_state(cx)
        } else if hit_count == 0 && !self.palette.session.is_in_flight() {
            self.render_empty_state(&status, cx)
        } else {
            let counts = Arc::clone(&bare_key_counts);
            let list = v_virtual_list(
                cx.entity(),
                "search-virtual-list",
                row_sizes,
                move |app, range, window, cx| {
                    let hits = app.palette.session.hits();
                    let total = hits.len();
                    let highlighted = app.palette.session.highlighted().cloned();
                    let fleet = app.host.read(cx).fleet.clone();
                    range
                        .filter_map(|ix| {
                            let hit = hits.get(ix)?.clone();
                            let selected = highlighted.as_ref() == Some(&hit.scoped_key);
                            let duplicate_bare =
                                counts.get(&hit.scoped_key.key).copied().unwrap_or(0) > 1;
                            Some(app.render_hit_row(
                                &hit,
                                ix,
                                total,
                                selected,
                                duplicate_bare,
                                &fleet,
                                window,
                                cx,
                            ))
                        })
                        .collect()
                },
            )
            .track_scroll(&scroll_handle)
            .flex_1()
            .min_h_0()
            .size_full();

            div()
                .id("search-results")
                .role(Role::ListBox)
                .aria_label("Search results")
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(list)
                .child(Scrollbar::vertical(&scroll_handle))
                .test_support()
                .into_any_element()
        };

        v_flex()
            .id("search-panel")
            .role(if docked { Role::Region } else { Role::Dialog })
            .aria_label("Universal search")
            .test_support()
            .track_focus(&self.palette.focus_handle)
            .capture_key_down(cx.listener(Self::handle_palette_key_down))
            .w_full()
            .when(docked, |panel| panel.h_full())
            .when(!docked, |panel| {
                panel
                    .when(pinned || compact_viewport, |p| p.h_full())
                    .when(!pinned && !compact_viewport, |p| {
                        p.h(rems(26.0)).max_h(rems(28.0))
                    })
                    .rounded(radius)
                    .border_1()
                    .border_color(border)
                    .shadow_lg()
                    .overflow_hidden()
            })
            .bg(bg)
            .text_color(fg)
            .text_size(rems(0.75))
            .line_height(rems(1.125))
            .child(self.render_palette_header(docked, pinned, border, &palette, cx))
            .when(!chips.is_empty(), |panel| {
                panel.child(self.render_scope_chips(&chips, border, cx))
            })
            .when(ambiguous, |panel| {
                panel.child(self.render_ambiguous_banner(border, &palette, cx))
            })
            .when_some(stale_notice, |panel, reason| {
                panel.child(self.render_stale_banner(&reason, border, cx))
            })
            .when_some(
                self.render_status_strip(&status, border, &palette, cx),
                |panel, strip| panel.child(strip),
            )
            .child(body)
            .child(self.render_palette_footer(docked, hit_count, border, &palette))
            .into_any_element()
    }

    fn render_palette_header(
        &self,
        docked: bool,
        pinned: bool,
        border: Hsla,
        palette: &CanvasPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .flex_shrink_0()
            .px(rems(0.5))
            .py(rems(0.375))
            .gap(rems(0.25))
            .border_b_1()
            .border_color(border)
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.palette.input)
                        .id("search-input")
                        .aria_label(SEARCH_PLACEHOLDER)
                        .small()
                        .appearance(false)
                        .p_0()
                        .prefix(
                            Icon::new(IconName::Search)
                                .xsmall()
                                .text_color(palette.ink_muted),
                        ),
                ),
            )
            .child(
                Button::new("search-pin")
                    .xsmall()
                    .ghost()
                    .selected(pinned)
                    .toggled(pinned)
                    .icon(Icon::new(if pinned {
                        IconName::PinOff
                    } else {
                        IconName::Pin
                    }))
                    .label(if pinned { "Unpin" } else { "Pin" })
                    .accessibility_label(if pinned {
                        "Unpin search panel"
                    } else {
                        "Pin search panel"
                    })
                    .tooltip(if pinned {
                        "Unpin search panel"
                    } else {
                        "Pin search to left dock"
                    })
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.toggle_search_pin(window, cx);
                    })),
            )
            .when(!docked, |header| {
                header.child(
                    Button::new("search-close")
                        .xsmall()
                        .ghost()
                        .icon(Icon::new(IconName::X))
                        .accessibility_label("Close search")
                        .tooltip("Close search (Esc)")
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.dismiss_search(window, cx);
                        })),
                )
            })
    }

    fn render_scope_chips(
        &self,
        chips: &[ScopeChip],
        border: Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = cx.theme().muted;
        let muted_fg = cx.theme().muted_foreground;
        h_flex()
            .id("search-chips")
            .role(Role::Group)
            .aria_label("Active search filters")
            .flex_shrink_0()
            .flex_wrap()
            .px(rems(0.5))
            .py(rems(0.25))
            .gap(rems(0.25))
            .border_b_1()
            .border_color(border)
            .children(chips.iter().enumerate().map(|(ix, chip)| {
                let fragment = chip.as_query_fragment();
                let chip_clone = chip.clone();
                h_flex()
                    .gap(rems(0.125))
                    .pl(rems(0.375))
                    .pr(rems(0.125))
                    .py(rems(0.0625))
                    .rounded(cx.theme().radius)
                    .bg(muted)
                    .text_size(rems(0.6875))
                    .child(
                        div()
                            .text_color(cx.theme().foreground)
                            .child(fragment.clone()),
                    )
                    .child(
                        Button::new(SharedString::from(format!("search-chip-{ix}")))
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::X).xsmall().text_color(muted_fg))
                            .accessibility_label(format!("Remove filter {fragment}"))
                            .tooltip(format!("Remove {fragment}"))
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.remove_scope_chip(&chip_clone, window, cx);
                            })),
                    )
            }))
            .test_support()
    }

    fn render_ambiguous_banner(
        &self,
        border: Hsla,
        palette: &CanvasPalette,
        cx: &App,
    ) -> impl IntoElement {
        h_flex()
            .id("search-ambiguous")
            .role(Role::Status)
            .flex_shrink_0()
            .px(rems(0.625))
            .py(rems(0.3125))
            .gap(rems(0.375))
            .border_b_1()
            .border_color(border)
            .bg(cx.theme().muted)
            .text_size(rems(0.6875))
            .text_color(palette.ink)
            .child(
                Icon::new(IconName::TriangleAlert)
                    .xsmall()
                    .text_color(strained(cx)),
            )
            .child("Multiple matches — choose a row with ↑/↓ or click")
            .test_support()
    }

    fn render_stale_banner(
        &self,
        reason: &str,
        border: Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let warn = strained(cx);
        h_flex()
            .id("search-stale")
            .role(Role::Status)
            .flex_shrink_0()
            .px(rems(0.625))
            .py(rems(0.375))
            .gap(rems(0.375))
            .border_b_1()
            .border_color(border)
            .bg(warn.opacity(0.10))
            .text_size(rems(0.6875))
            .child(Icon::new(IconName::TriangleAlert).xsmall().text_color(warn))
            .child(div().flex_1().min_w_0().child(reason.to_owned()))
            .child(
                Button::new("search-stale-refresh")
                    .xsmall()
                    .outline()
                    .icon(Icon::new(IconName::RefreshCw).xsmall())
                    .label("Refresh")
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.refresh_search(cx);
                    })),
            )
            .test_support()
    }

    fn render_status_strip(
        &self,
        status: &SearchOverallStatus,
        border: Hsla,
        palette: &CanvasPalette,
        cx: &App,
    ) -> Option<AnyElement> {
        let (icon, text): (AnyElement, String) = match status {
            SearchOverallStatus::Indexing { hits, in_flight } => (
                Spinner::new().xsmall().into_any_element(),
                format!("Indexing ({in_flight} source(s) remaining, {hits} matches so far)…"),
            ),
            SearchOverallStatus::Partial { reasons, .. } => (
                Icon::new(IconName::TriangleAlert)
                    .xsmall()
                    .text_color(strained(cx))
                    .into_any_element(),
                format!("Partial results · {}", reasons.join("; ")),
            ),
            SearchOverallStatus::Offline { sources } => (
                Icon::new(IconName::WifiOff)
                    .xsmall()
                    .text_color(palette.ink_muted)
                    .into_any_element(),
                format!("Offline source(s): {}", sources.join(", ")),
            ),
            SearchOverallStatus::Failed { errors } => (
                Icon::new(IconName::TriangleAlert)
                    .xsmall()
                    .text_color(cx.theme().red)
                    .into_any_element(),
                format!("Search error: {}", errors.join("; ")),
            ),
            SearchOverallStatus::Idle
            | SearchOverallStatus::Ready { .. }
            | SearchOverallStatus::NoMatch => return None,
        };
        Some(
            h_flex()
                .id("search-status")
                .role(Role::Status)
                .flex_shrink_0()
                .px(rems(0.625))
                .py(rems(0.25))
                .gap(rems(0.375))
                .border_b_1()
                .border_color(border)
                .text_size(rems(0.6875))
                .text_color(palette.ink_muted)
                .child(icon)
                .child(div().flex_1().truncate().child(text))
                .test_support()
                .into_any_element(),
        )
    }

    fn render_idle_state(&self, cx: &App) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let mut enabled_sources: Vec<String> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for provider in &self.palette.providers {
            let desc = provider.source();
            if self.palette.session.allowed().is_source_allowed(&desc.id)
                && seen.insert(desc.id.clone())
            {
                enabled_sources.push(format!("{} ({})", desc.label, desc.origin.label()));
            }
        }
        let sources_text = if enabled_sources.is_empty() {
            "No searchable sources enabled".to_owned()
        } else {
            format!("Searching: {}", enabled_sources.join(" · "))
        };
        v_flex()
            .id("search-idle")
            .role(Role::Status)
            .flex_1()
            .min_h_0()
            .p(rems(0.75))
            .gap(rems(0.5))
            .text_color(palette.ink_muted)
            .child(
                div()
                    .text_size(rems(0.75))
                    .text_color(palette.ink)
                    .child("Jump across commits, decisions, files, machines, and runs"),
            )
            .child(
                div()
                    .text_size(rems(0.6875))
                    .child("Filters: type:commit, repo:name, path:prefix, \"quoted phrase\", #63322, or commit OID"),
            )
            .child(div().text_size(rems(0.6875)).child(sources_text))
            .test_support()
            .into_any_element()
    }

    fn render_empty_state(&self, status: &SearchOverallStatus, cx: &App) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let message = match status {
            SearchOverallStatus::Offline { sources } => {
                format!(
                    "No local matches; offline source(s): {}",
                    sources.join(", ")
                )
            }
            SearchOverallStatus::Failed { errors } => {
                format!("Lookup failed: {}", errors.join("; "))
            }
            _ => "No matching results in enabled sources".to_owned(),
        };
        v_flex()
            .id("search-empty")
            .role(Role::Status)
            .flex_1()
            .min_h_0()
            .p(rems(0.75))
            .gap(rems(0.25))
            .text_color(palette.ink_muted)
            .child(
                div()
                    .text_size(rems(0.75))
                    .text_color(palette.ink)
                    .child(message),
            )
            .child(
                div()
                    .text_size(rems(0.6875))
                    .child("Check the spelling or clear active filters."),
            )
            .test_support()
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_hit_row(
        &self,
        hit: &SearchHit,
        ix: usize,
        total: usize,
        selected: bool,
        duplicate_bare_key: bool,
        fleet: &Fleet,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();
        let row_id = if duplicate_bare_key {
            format!(
                "search-hit-{}::{}",
                hit.scoped_key.source_id, hit.scoped_key.key
            )
        } else {
            format!("search-hit-{}", hit.scoped_key.key)
        };
        let scoped_key = hit.scoped_key.clone();
        let icon_el = hit_tile(hit, fleet, selected, window, cx);
        let origin_tag = hit.origin.label();
        let kind_label = hit.kind.label().to_owned();
        let meta = if hit.context.is_empty() {
            format!(
                "{} · {} · {}",
                hit.source_label, origin_tag, hit.match_reason
            )
        } else {
            format!(
                "{} · {} ({}) · {}",
                hit.context, hit.source_label, origin_tag, hit.match_reason
            )
        };
        let spoken = format!(
            "{}, {}, {}, {}, {}",
            hit.label, kind_label, hit.source_label, origin_tag, hit.match_reason
        );

        let selected_bg = theme.blue.opacity(0.12);
        let hover_bg = theme.muted;

        h_flex()
            .id(SharedString::from(row_id))
            .role(Role::ListBoxOption)
            .aria_label(spoken)
            .aria_selected(selected)
            .aria_position_in_set(ix + 1)
            .aria_size_of_set(total)
            .when(selected, |row| row.aria_active_descendant())
            .w_full()
            .h(rems(HIT_ROW_HEIGHT_REMS))
            .px(rems(0.5))
            .py(rems(0.3125))
            .gap(rems(0.5))
            .items_center()
            .when(selected, |row| row.bg(selected_bg))
            .when(!selected, |row| row.hover(|r| r.bg(hover_bg)))
            .on_click(cx.listener(move |app, _, window, cx| {
                app.commit_palette_activation(Some(&scoped_key), window, cx);
            }))
            .child(icon_el)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(rems(0.0625))
                    .child(
                        h_flex()
                            .gap(rems(0.375))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems(0.75))
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(palette.ink)
                                    .child(hit.label.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(rems(0.65625))
                                    .text_color(if selected {
                                        theme.blue
                                    } else {
                                        palette.ink_muted
                                    })
                                    .child(kind_label),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(rems(0.6875))
                            .text_color(palette.ink_muted)
                            .child(meta),
                    ),
            )
            .test_support()
            .into_any_element()
    }

    fn render_palette_footer(
        &self,
        docked: bool,
        hit_count: usize,
        border: Hsla,
        palette: &CanvasPalette,
    ) -> impl IntoElement {
        let count_text = match hit_count {
            0 => String::new(),
            1 => "1 match".to_owned(),
            n => format!("{n} matches"),
        };
        let esc_label = if docked { "Esc focus" } else { "Esc close" };
        h_flex()
            .flex_shrink_0()
            .px(rems(0.625))
            .py(rems(0.3125))
            .gap(rems(0.5))
            .border_t_1()
            .border_color(border)
            .text_size(rems(0.65625))
            .text_color(palette.ink_muted)
            .child(format!("↑↓ select · ↵ open · {esc_label}"))
            .child(div().flex_1())
            .when(!count_text.is_empty(), |footer| footer.child(count_text))
    }
}

/// Renders the 18×18 (`1.125rem`) list tile for a search hit (§2, §6.6).
/// Uses the app's native `git_art::glyph` for the 28-key catalog and `look::plate` for Compute.
fn hit_tile(
    hit: &SearchHit,
    fleet: &Fleet,
    selected: bool,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let palette = CanvasPalette::of(cx);
    let tint = if selected || matches!(hit.kind, SearchKind::Machine | SearchKind::Run) {
        cx.theme().blue
    } else {
        palette.ink
    };

    if hit.kind == SearchKind::Machine
        && let Some(id) = hit.scoped_key.key.strip_prefix("machine:")
        && let Some(machine) = fleet.machine(id)
    {
        return plate(machine_icon(machine.kind), tint, 1.125);
    }

    let glyph_px = 0.75 * f32::from(window.rem_size());
    h_flex()
        .size(rems(1.125))
        .flex_shrink_0()
        .justify_center()
        .rounded(rems(0.28125))
        .bg(tint.opacity(0.11))
        .child(crate::git_art::glyph(&hit.icon_key, glyph_px, tint))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_graph_history::navigation::{Lens, Tab};
    use gpui_graph_history::search::{
        RecordProviderBuilder, SearchRecord, SourceDescriptor, SourceOrigin,
    };
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyWindowHandle, Bounds, TestAppContext, WindowBounds, WindowOptions};

    fn open_test_app(
        cx: &mut TestAppContext,
        width: f32,
        height: f32,
    ) -> (AnyWindowHandle, Entity<FleetApp>) {
        let opening = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::app::bind_keys(cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(width), px(height)),
                    ))),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        let mut app = FleetApp::new(crate::fixture::fleet(), window, cx);
                        app.real_time = false;
                        app
                    })
                },
            )
        });
        let (handle, app) = cx
            .foreground_executor()
            .block_test(opening)
            .expect("open palette test window");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
        (handle, app)
    }

    fn settle_search(cx: &mut TestAppContext, window: AnyWindowHandle) {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
    }

    fn type_query(window: &mut Window, query: &str, cx: &mut App) {
        window.click("search-input", cx);
        window.press("secondary-a", cx);
        window.press("backspace", cx);
        window.input(query, cx);
    }

    #[gpui_kit::test]
    fn cmd_k_opens_focuses_search_and_escape_restores_without_side_effects(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = open_test_app(cx, 1360.0, 860.0);

        cx.update_window(window, |_, window, cx| {
            window.press("cmd-k", cx);
            window.render_frame(cx);
            assert!(app.read(cx).palette.visible());
            assert!(app.read(cx).palette.focused(window, cx));
            assert_eq!(window.find("search-input").focused(), Some(true));
            window.input("Mac mini", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("machine:mac-mini")
            );
            assert_eq!(
                app.read(cx).palette.hit_scoped_keys().first(),
                Some(&ScopedKey::new(
                    compute::SAMPLE_COMPUTE_SOURCE_ID,
                    "machine:mac-mini"
                ))
            );
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!app.read(cx).palette.visible());
            assert!(!app.read(cx).palette.focused(window, cx));
            // Escape must not have opened the machine or switched features.
            assert!(!app.read(cx).git.active);
            assert_eq!(
                app.read(cx).host().read(cx).view(),
                crate::host::View::Fleet
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn search_from_compute_lands_on_git_commit_details_and_handles_replay(cx: &mut TestAppContext) {
        let (window, app) = open_test_app(cx, 1360.0, 860.0);

        // Register Zed example (before replay), then return to Compute.
        cx.update_window(window, |_, window, cx| {
            app.update(cx, |app, cx| {
                app.open_example(window, cx);
                app.set_feature(false, window, cx);
            });
            window.render_frame(cx);
            assert!(!app.read(cx).git.active);

            // Pre-replay: d5b6a7f must be withheld.
            window.press("cmd-k", cx);
            window.input("d5b6a7f", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert!(app.read(cx).palette.hit_keys().is_empty());
            assert!(window.try_find("search-empty").is_some());

            // Replace with 9bf75d5 via real keyboard editing and press Return -> Git / Commits / Details.
            type_query(window, "9bf75d5", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("commit:9bf75d543485f1778362fedf27faf245146da531")
            );
            window.press("enter", cx);
            window.render_frame(cx);
            let state = app.read(cx);
            assert!(!state.palette.visible(), "transient palette closes on jump");
            assert!(state.git.active);
            assert_eq!(
                state.git.location.key,
                "commit:9bf75d543485f1778362fedf27faf245146da531"
            );
            assert_eq!(state.git.location.lens, Lens::Commits);
            assert_eq!(state.git.location.tab, Tab::Details);

            // Replay new HEAD -> d5b6a7f becomes searchable immediately.
            app.update(cx, |app, cx| app.replay_example(window, cx));
            window.press("cmd-k", cx);
            type_query(window, "d5b6a7f", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, _, cx| {
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("commit:d5b6a7f1ec4610dd58ee71a199581eed3ac5ada0")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn scope_chips_evidence_and_clear_chip_work_via_ui(cx: &mut TestAppContext) {
        let (window, app) = open_test_app(cx, 1360.0, 860.0);

        cx.update_window(window, |_, window, cx| {
            app.update(cx, |app, cx| {
                app.open_example(window, cx);
                app.replay_example(window, cx);
            });
            window.press("cmd-k", cx);
            window.input("type:commit 0943bcb", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert_eq!(app.read(cx).palette.scope_chips().len(), 1);
            assert!(window.try_find("search-chips").is_some());
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("commit:0943bcb76cd57b06f35bb8ef7885368e24205527")
            );

            // Clicking chip clear removes `type:commit` from real InputState and keeps `0943bcb`.
            window.click("search-chip-0", cx);
            window.render_frame(cx);
            assert!(app.read(cx).palette.scope_chips().is_empty());
            assert_eq!(app.read(cx).palette.query(cx), "0943bcb");
        })
        .unwrap();
        settle_search(cx, window);

        // #63322 lands in Decisions / Details.
        cx.update_window(window, |_, window, cx| {
            type_query(window, "#63322", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("pr:63322")
            );
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(app.read(cx).git.location.key, "pr:63322");
            assert_eq!(app.read(cx).git.location.lens, Lens::Decisions);
            assert_eq!(app.read(cx).git.location.tab, Tab::Details);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ambiguous_compute_search_blocks_return_until_arrow_or_click_and_never_dispatches(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = open_test_app(cx, 1360.0, 860.0);
        let queue_before = cx.read(|cx| app.read(cx).host().read(cx).fleet.queue.clone());

        cx.update_window(window, |_, window, cx| {
            window.press("cmd-k", cx);
            window.input("Search engine", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert!(app.read(cx).palette.is_ambiguous());
            assert!(window.try_find("search-ambiguous").is_some());
            let first_hl = app.read(cx).palette.highlighted_key();

            // Return on unresolved ambiguity MUST NOT auto-jump.
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(app.read(cx).palette.visible());
            assert_eq!(
                app.read(cx).host().read(cx).view(),
                crate::host::View::Fleet
            );

            // Arrow Down moves highlight without moving graph, and makes selection explicit.
            window.press("down", cx);
            window.render_frame(cx);
            let next_hl = app.read(cx).palette.highlighted_key();
            assert_ne!(next_hl, first_hl);
            assert_eq!(
                app.read(cx).host().read(cx).view(),
                crate::host::View::Fleet
            );

            // Clicking a specific row activates it directly with zero job dispatch.
            window.click("search-hit-build:mac-mini/m1", cx);
            window.render_frame(cx);
            assert!(!app.read(cx).palette.visible());
            assert_eq!(
                app.read(cx).host().read(cx).fleet.queue,
                queue_before,
                "opening a Compute search hit must never dispatch a job"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn pin_unpin_and_compact_overlay_preserve_query_results_and_highlight(cx: &mut TestAppContext) {
        let (window, app) = open_test_app(cx, 1360.0, 860.0);

        // Open Git example so the right drawer occupies split width (348 wide, 308 compact):
        // 1360 - 280 - 348 = 732 >= 520 (docked), while 940 - 280 - 308 = 352 < 520 (overlay).
        cx.update_window(window, |_, window, cx| {
            app.update(cx, |app, cx| app.open_example(window, cx));
            window.render_frame(cx);
            window.press("cmd-k", cx);
            window.input("Search engine", cx);
        })
        .unwrap();
        settle_search(cx, window);

        let (saved_query, saved_hits, saved_hl) = cx
            .update_window(window, |_, window, cx| {
                window.press("down", cx);
                window.render_frame(cx);
                let p = &app.read(cx).palette;
                let state = (p.query(cx), p.hit_keys(), p.highlighted_scoped_key());
                assert!(state.2.is_some());

                // Pin in wide mode -> docked left panel (~280px), preserving state.
                window.click("search-pin", cx);
                window.render_frame(cx);
                let p = &app.read(cx).palette;
                assert!(p.pinned());
                assert!(p.visible());
                assert_eq!(p.query(cx), state.0);
                assert_eq!(p.hit_keys(), state.1);
                assert_eq!(p.highlighted_scoped_key(), state.2);
                assert!(window.try_find("search-overlay-backdrop").is_none());
                let panel_w = f32::from(window.find("search-panel").bounds().size.width);
                assert!(
                    (panel_w - 280.0).abs() <= 4.0,
                    "docked left search width should be ~280, got {panel_w}"
                );
                state
            })
            .unwrap();

        // Resize to compact (940x640) -> becomes overlay while remembering pinned=true and state.
        cx.simulate_window_resize(window, size(px(940.0), px(640.0)));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let p = &app.read(cx).palette;
            assert!(p.pinned(), "pinned preference remembered in compact mode");
            assert!(p.visible());
            assert_eq!(p.query(cx), saved_query);
            assert_eq!(p.hit_keys(), saved_hits);
            assert_eq!(p.highlighted_scoped_key(), saved_hl);
            assert!(window.try_find("search-panel").is_some());
            assert!(
                window.try_find("search-overlay-backdrop").is_some(),
                "narrow viewport turns pinned dock into compact overlay"
            );

            // Audit #8 regression: Escape on a pinned compact overlay MUST dismiss it while
            // keeping the pinned preference intact.
            window.press("escape", cx);
            window.render_frame(cx);
            let p = &app.read(cx).palette;
            assert!(
                !p.visible(),
                "Escape must dismiss pinned compact overlay instead of reopening it"
            );
            assert!(
                p.pinned(),
                "pinned preference must survive compact overlay dismissal"
            );
            assert!(!p.focused(window, cx));
            assert!(window.try_find("search-panel").is_none());
        })
        .unwrap();

        // Resizing back to wide and pressing Cmd-K restores the docked left panel with query &
        // pinned preference intact; Escape while docked unfocuses without closing the dock.
        cx.simulate_window_resize(window, size(px(1360.0), px(860.0)));
        cx.update_window(window, |_, window, cx| {
            window.press("cmd-k", cx);
            window.render_frame(cx);
            let p = &app.read(cx).palette;
            assert!(p.visible());
            assert!(p.pinned());
            assert!(p.focused(window, cx));
            assert_eq!(p.query(cx), saved_query);
            assert_eq!(p.hit_keys(), saved_hits);
            assert_eq!(p.highlighted_scoped_key(), saved_hl);
            assert!(window.try_find("search-overlay-backdrop").is_none());

            // Escape while focused in wide docked panel unfocuses without closing the dock.
            window.press("escape", cx);
            window.render_frame(cx);
            let p = &app.read(cx).palette;
            assert!(p.visible(), "wide docked panel stays open on Escape");
            assert!(p.pinned());
            assert!(!p.focused(window, cx));

            // Unpin preserves query, hits, and highlighted row.
            window.click("search-pin", cx);
            window.render_frame(cx);
            let p = &app.read(cx).palette;
            assert!(!p.pinned());
            assert_eq!(p.query(cx), saved_query);
            assert_eq!(p.hit_keys(), saved_hits);
            assert_eq!(p.highlighted_scoped_key(), saved_hl);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn revocation_extension_provider_and_stale_target_guard(cx: &mut TestAppContext) {
        let (window, app) = open_test_app(cx, 1360.0, 860.0);

        // Register example + test-documents provider (with an inaccessible private doc).
        cx.update_window(window, |_, window, cx| {
            app.update(cx, |app, cx| {
                app.open_example(window, cx);
                let docs_source = SourceDescriptor::new(
                    "test-documents",
                    "Test documents",
                    SourceOrigin::Test,
                    None,
                );
                let docs = Arc::new(
                    RecordProviderBuilder::new("test-documents", docs_source)
                        .record(SearchRecord::opaque(
                            "test-documents",
                            "test-documents",
                            "doc:streets",
                            SearchKind::Custom("Document".into()),
                            "Street plan",
                            "Archive",
                            "doc:streets",
                        ))
                        .record(
                            SearchRecord::opaque(
                                "test-documents",
                                "test-documents",
                                "doc:private",
                                SearchKind::Custom("Document".into()),
                                "Unpublished canal schedule",
                                "Restricted",
                                "doc:private",
                            )
                            .with_accessible(false),
                        )
                        .build(),
                );
                app.palette.register_extra_provider(docs, true);
            });
            window.press("cmd-k", cx);
            window.click("search-pin", cx);
            window.input("Unpublished canal schedule", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert!(app.read(cx).palette.hit_keys().is_empty());
            assert!(window.try_find("search-empty").is_some());

            // Authorized opaque hit routes cleanly without modifying the search engine.
            type_query(window, "street plan", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("doc:streets")
            );
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(matches!(
                app.read(cx).palette.last_opaque_activation(),
                Some(SearchDestination::Opaque { key, .. }) if key == "doc:streets"
            ));

            // Search for 9bf75d5, then revoke its source while search is open -> immediate purge.
            type_query(window, "9bf75d5", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("commit:9bf75d543485f1778362fedf27faf245146da531")
            );
            let gen_before = app.read(cx).palette.generation();
            app.update(cx, |app, cx| {
                app.git_revoke_source("zed-example:selection", window, cx);
            });
            assert!(app.read(cx).palette.generation() > gen_before);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert!(
                app.read(cx).palette.hit_keys().is_empty(),
                "revoked source hits must be purged immediately"
            );
            assert!(window.try_find("search-empty").is_some());

            // Stale destination validation: search receipts commit 0943bcb, remove snapshot behind
            // search's back, press Return -> current view stays intact and stale banner appears.
            type_query(window, "0943bcb", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("commit:0943bcb76cd57b06f35bb8ef7885368e24205527")
            );
            let loc_before = app.read(cx).git.location.clone();
            app.update(cx, |app, _| {
                app.git
                    .sources
                    .retain(|s| s.case_id.as_deref() != Some("receipts"));
            });
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(
                app.read(cx).git.location,
                loc_before,
                "stale target must not replace committed view"
            );
            assert!(app.read(cx).palette.stale_notice().is_some());
            assert!(window.try_find("search-stale").is_some());
            assert!(window.try_find("search-stale-refresh").is_some());

            // Clicking Refresh in stale banner re-syncs sources and clears stale hit.
            window.click("search-stale-refresh", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            let p = &app.read(cx).palette;
            assert!(p.stale_notice().is_none());
            assert!(p.hit_keys().is_empty());
            assert!(
                window.try_find("search-empty").is_some(),
                "expected search-empty; status={:?} in_flight={} providers={} engine={:?} coverage={:?} cancelled={:?} task_some={} gen={} query={:?}",
                p.status(),
                p.session.is_in_flight(),
                p.providers.len(),
                p.engine.provider_ids(),
                p.session.coverage(),
                p.active_request.as_ref().map(|r| r.cancel.is_cancelled()),
                p.search_task.is_some(),
                p.generation(),
                p.query(cx),
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn defer_sample_compute_hides_sample_hits_until_compute_opened_and_keeps_live(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = open_test_app(cx, 1360.0, 860.0);

        // Simulate CLI `--git <private>`: defer_sample_compute = true excludes sample Compute hits.
        cx.update_window(window, |_, window, cx| {
            app.update(cx, |app, cx| {
                app.git.defer_sample_compute = true;
                app.refresh_search(cx);
            });
            window.press("cmd-k", cx);
            window.input("Mac mini", cx);
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, window, cx| {
            assert!(
                app.read(cx).palette.hit_keys().is_empty(),
                "sample Compute must not mix into private --git mode while deferred"
            );
            assert!(window.try_find("search-empty").is_some());

            // Explicitly opening Compute clears defer_sample_compute and enables sample hits.
            app.update(cx, |app, cx| {
                app.git.defer_sample_compute = false;
                app.refresh_search(cx);
            });
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, _, cx| {
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("machine:mac-mini")
            );
        })
        .unwrap();

        // Live Compute is never excluded even if defer_sample_compute is true.
        cx.update_window(window, |_, _, cx| {
            app.update(cx, |app, cx| {
                app.host().update(cx, |host, cx| {
                    host.fleet.origin = crate::telemetry::Origin::Live {
                        from: "tailnet".to_owned(),
                    };
                    cx.notify();
                });
                app.git.defer_sample_compute = true;
                app.refresh_search(cx);
            });
        })
        .unwrap();
        settle_search(cx, window);

        cx.update_window(window, |_, _, cx| {
            assert_eq!(
                app.read(cx).palette.hit_keys().first().map(String::as_str),
                Some("machine:mac-mini"),
                "live Compute sources remain searchable even when sample Compute is deferred"
            );
        })
        .unwrap();
    }
}
