//! Import batch selection is independent of the engine's execution queue.
use super::*;
impl RegistrationState {
    pub fn visible_emails(&self) -> impl Iterator<Item = &Email> {
        self.visible_email_indices
            .iter()
            .filter_map(|index| self.emails.get(*index))
    }
    fn rebuild_batch_emails(&mut self) {
        let indices = self
            .emails
            .iter()
            .enumerate()
            .map(|(index, email)| (email.id.as_str(), index))
            .collect::<std::collections::HashMap<_, _>>();
        self.visible_email_indices = self
            .import_batches
            .iter()
            .find(|batch| Some(&batch.id) == self.selected_import_batch.as_ref())
            .into_iter()
            .flat_map(|batch| &batch.email_ids)
            .filter_map(|id| indices.get(id.as_str()).copied())
            .collect();
        if !self
            .visible_emails()
            .any(|email| Some(&email.id) == self.selected_email.as_ref())
        {
            let selected = self.visible_emails().next().map(|email| email.id.clone());
            self.selected_email = selected;
            self.events.clear();
            self.events_scroll = UniformListScrollHandle::default();
        }
        self.emails_scroll = UniformListScrollHandle::default();
    }
    fn clear_execution_batch(&mut self) {
        self.batch_pending.clear();
        self.batch_emails.clear();
        self.batch_device = None;
        self.batch_import_id = None;
        self.batch_total = 0;
        self.batch_finished = 0;
    }
}
impl AddressBookApp {
    pub(super) fn sync_registration_import_batches(&mut self) {
        let state = &mut self.registration;
        if !state
            .import_batches
            .iter()
            .any(|batch| Some(&batch.id) == state.selected_import_batch.as_ref())
        {
            state.selected_import_batch =
                state.import_batches.first().map(|batch| batch.id.clone());
        }
        state.rebuild_batch_emails();
        // Queues belong to an import ID, not merely a subset of its addresses.
        // Old queues without an import ID can still resume their individual
        // checkpoint; batch start rebuilds candidates from the selected import.
        if state.execution.is_none() && state.batch_import_id != state.selected_import_batch {
            state.clear_execution_batch();
        }
    }
    pub(super) fn select_registration_import_batch(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.registration.execution.is_some() || self.registration.loading {
            return;
        }
        if self.registration.selected_import_batch.as_deref() == Some(id) {
            return;
        }
        if !self
            .registration
            .import_batches
            .iter()
            .any(|batch| batch.id == id)
        {
            return;
        }
        self.registration.selected_import_batch = Some(id.to_owned());
        self.registration.clear_execution_batch();
        self.registration.error = None;
        self.registration.selected_node = None;
        self.registration.resume_node = None;
        self.sync_registration_import_batches();
        self.load_registration_events(cx);
        cx.notify();
    }
}
