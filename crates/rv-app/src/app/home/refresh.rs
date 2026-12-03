//! Scoped card reads share the full loader's queue, so older snapshots cannot
//! overwrite newer local updates or a changed search/filter.
use super::*;

pub(super) fn tag_choices(memberships: &HashMap<AppId, Vec<String>>) -> Vec<String> {
    let mut tags: Vec<_> = memberships
        .values()
        .flatten()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    // Match SQLite's NOCASE, then case-sensitive ordering for ties.
    tags.sort_by(|a, b| {
        a.to_ascii_lowercase()
            .cmp(&b.to_ascii_lowercase())
            .then_with(|| a.cmp(b))
    });
    tags
}

pub(super) fn read_contexts(
    store: &WorkspaceStore,
    apps: &[AppInstance],
) -> Result<HashMap<AppId, CardContext>, String> {
    apps.iter()
        .filter(|app| rv_business::strategy(&app.bundle_id).is_some())
        .map(|app| {
            let auth = store.auth(&app.id).map_err(|e| e.to_string())?;
            let catalogue_only = auth.is_none()
                && store
                    .app_state_info(&app.id)
                    .map_err(|e| e.to_string())?
                    .is_none();
            Ok((
                app.id.clone(),
                CardContext {
                    expiry: auth
                        .map(|auth| auth.token_expirations())
                        .unwrap_or_default(),
                    token_source: store.token_source(&app.id).map_err(|e| e.to_string())?,
                    proxy_name: store
                        .proxy_name_for_app(&app.id)
                        .map_err(|e| e.to_string())?,
                    execution: store.execution(&app.id).map_err(|e| e.to_string())?,
                    keepalive_enabled: store
                        .keepalive_enabled(&app.id)
                        .map_err(|e| e.to_string())?,
                    catalogue_only,
                },
            ))
        })
        .collect()
}

impl AddressBookApp {
    pub(in crate::app) fn refresh_home_rows(
        &mut self,
        ids: impl IntoIterator<Item = AppId>,
        tags: bool,
        cx: &mut Context<Self>,
    ) {
        self.home.pending_rows.extend(ids);
        self.home.pending_tags |= tags;
        if self.home.loading
            || self.home.row_loading
            || self.home.reload_queued
            || self.home.pending_rows.is_empty()
        {
            return;
        }
        let ids: Vec<_> = std::mem::take(&mut self.home.pending_rows)
            .into_iter()
            .collect();
        let tags = std::mem::take(&mut self.home.pending_tags);
        self.home.row_loading = true;
        #[cfg(test)]
        self.home.row_reads.push(ids.clone());
        let text = self.query(cx);
        let filter = self.home.filter;
        let tag = self.home.tag.clone();
        let paths = self.book.paths().clone();
        let chat_accounts_sequence = self.chat.data_sequences[0];
        let cached_icons: std::collections::HashSet<_> = self.home.icons.keys().cloned().collect();
        cx.spawn(async move |this, cx| {
            let query_ids = ids.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let store = WorkspaceStore::open(&paths).map_err(|e| e.to_string())?;
                    let chat_accounts =
                        Some(rv_business::chat::accounts_for_apps(&paths, &query_ids)?);
                    let apps = store
                        .list_for_ids(
                            &AppQuery {
                                text: &text,
                                filter,
                                tag: tag.as_deref(),
                                ..Default::default()
                            },
                            &query_ids,
                        )
                        .map_err(|e| e.to_string())?;
                    let links = apps
                        .iter()
                        .map(|app| store.backups(&app.id).map(|links| (app.id.clone(), links)))
                        .collect::<Result<HashMap<_, _>, _>>()
                        .map_err(|e| e.to_string())?;
                    let contexts = read_contexts(&store, &apps)?;
                    let mut previews = rv_business::data::read_previews(&store, &apps)?;
                    for row in previews.values_mut() {
                        rv_business::assets::local(&paths, std::slice::from_mut(row));
                    }
                    let candidates = store
                        .rv_takeover_candidates_for(&query_ids)
                        .map_err(|e| e.to_string())?;
                    let tags = if tags {
                        Some(
                            store
                                .app_tags(Some(&query_ids))
                                .map_err(|e| e.to_string())?,
                        )
                    } else {
                        None
                    };
                    let bundles: std::collections::BTreeSet<_> =
                        apps.iter().map(|app| app.bundle_id.clone()).collect();
                    let icons: HashMap<_, _> = bundles
                        .into_iter()
                        .filter(|bundle| !cached_icons.contains(bundle))
                        .filter_map(|bundle| {
                            crate::app_icons::load(&paths, &bundle).map(|icon| (bundle, icon))
                        })
                        .collect();
                    Ok::<_, String>((
                        apps,
                        links,
                        contexts,
                        previews,
                        candidates,
                        tags,
                        icons,
                        chat_accounts,
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.home.row_loading = false;
                if this.chat.data_sequences[0] == chat_accounts_sequence {
                    if let Ok((_, _, _, _, _, _, _, Some(accounts))) = &result {
                        let changed: std::collections::HashSet<_> = ids.iter().cloned().collect();
                        let mut accounts: HashMap<_, _> = accounts
                            .iter()
                            .cloned()
                            .map(|account| (account.id.clone(), account))
                            .collect();
                        if this.chat.account_load_pending {
                            // Let that full load apply these newer summaries before
                            // it computes membership/dependent projection changes.
                            for id in &ids {
                                this.chat
                                    .hidden_account_patches
                                    .insert(id.clone(), accounts.remove(id));
                            }
                        } else {
                            this.chat.data_sequences[0] += 1;
                            this.chat.accounts.retain_mut(|account| {
                                if !changed.contains(&account.id) {
                                    return true;
                                }
                                if let Some(fresh) = accounts.remove(&account.id) {
                                    *account = fresh;
                                    true
                                } else {
                                    false
                                }
                            });
                            this.chat.accounts.extend(accounts.into_values());
                        }
                    }
                }
                // A user query/filter change has priority over the old projection.
                if !this.home.reload_queued {
                    match result {
                        Ok((apps, links, contexts, previews, candidates, tags, icons, _)) => {
                            let missing_icons: Vec<_> = apps
                                .iter()
                                .map(|app| app.bundle_id.clone())
                                .filter(|bundle| {
                                    !this.home.icons.contains_key(bundle)
                                        && !icons.contains_key(bundle)
                                })
                                .collect::<std::collections::BTreeSet<_>>()
                                .into_iter()
                                .collect();
                            let old_ids: Vec<_> =
                                this.home.apps.iter().map(|app| app.id.clone()).collect();
                            let changed: std::collections::HashSet<_> =
                                ids.iter().cloned().collect();
                            this.home.apps.retain(|app| !changed.contains(&app.id));
                            this.home.apps.extend(apps);
                            for id in &ids {
                                this.home.links.remove(id);
                                this.home.card_context.remove(id);
                                this.home.previews.remove(id);
                            }
                            this.home.links.extend(links);
                            this.home.card_context.extend(contexts);
                            this.home.previews.extend(previews);
                            super::sort_home_apps(
                                &mut this.home.apps,
                                &this.home.previews,
                                this.home.filter,
                            );
                            this.home.icons.extend(icons);
                            if !missing_icons.is_empty() {
                                for control in this.home.controls.values() {
                                    control.view.update(cx, |view, cx| {
                                        view.request_home_app_icons(missing_icons.clone(), cx)
                                    });
                                }
                            }
                            this.home
                                .takeover_candidates
                                .retain(|(id, _)| !changed.contains(id));
                            this.home.takeover_candidates.extend(candidates);
                            if let Some(tags) = tags {
                                for id in &ids {
                                    this.home.tag_memberships.remove(id);
                                }
                                this.home.tag_memberships.extend(tags);
                                this.home.available_tags = tag_choices(&this.home.tag_memberships);
                            }
                            if !old_ids.iter().eq(this.home.apps.iter().map(|app| &app.id)) {
                                this.home.card_columns = 0;
                            } else if this.home.card_columns > 0 {
                                let rows: std::collections::BTreeSet<_> = old_ids
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, id)| changed.contains(*id))
                                    .map(|(i, _)| i / this.home.card_columns)
                                    .collect();
                                for row in rows {
                                    this.home.card_list.remeasure_items(row..row + 1);
                                }
                            }
                            this.home.error = None;
                        }
                        Err(error) => {
                            tracing::error!(%error,"Scoped shop read failed");
                            this.home.error = Some("读取店铺失败，请重试".into());
                        }
                    }
                }
                cx.notify();
                this.finish_home_refresh(cx);
            });
        })
        .detach();
    }

    pub(super) fn finish_home_refresh(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.home.reload_queued) {
            self.reload_home(cx);
        } else if !self.home.pending_rows.is_empty() {
            self.refresh_home_rows([], false, cx);
        }
    }
}
