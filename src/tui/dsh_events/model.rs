use super::*;
use crate::dsh::{
    backend::{ModelScope, SelectedModel},
    client::DshApiError,
};

impl DshState {
    fn model_scope(&self) -> Option<ModelScope> {
        Some(ModelScope {
            session: self.current_session()?.to_owned(),
            generation: self.generation,
        })
    }

    fn owns_model_scope(&self, scope: &ModelScope) -> bool {
        self.connected
            && self.generation == scope.generation
            && self.current_session() == Some(scope.session.as_str())
    }
}

impl App {
    pub(super) fn open_dsh_models(&mut self) {
        let Some(dsh) = self.dsh.as_ref().filter(|dsh| dsh.connected) else {
            self.flash_message(UiMessage::new("tui.dsh_connecting"));
            return;
        };
        let Some(scope) = dsh.model_scope() else {
            self.flash_message(UiMessage::new("tui.no_active_session"));
            return;
        };
        dsh.send_task(DshTask::Models(scope));
        self.flash_message(UiMessage::new("tui.loading_models_progress"));
    }

    pub(in crate::tui) fn submit_dsh_model(
        &mut self,
        provider: String,
        model: String,
        effort: Option<String>,
    ) {
        let Some(dsh) = self.dsh.as_ref().filter(|dsh| dsh.connected) else {
            self.flash_message(UiMessage::new("tui.dsh_connecting"));
            return;
        };
        let Some(scope) = dsh.model_scope() else {
            self.flash_message(UiMessage::new("tui.no_active_session"));
            return;
        };
        dsh.send_task(DshTask::Select {
            scope,
            provider,
            model,
            effort,
        });
        self.flash_message(UiMessage::new("tui.selecting_model"));
    }

    pub(super) fn dsh_models_loaded(
        &mut self,
        scope: ModelScope,
        result: Result<Value, DshApiError>,
    ) {
        let Some(dsh) = self.dsh.as_mut().filter(|dsh| dsh.owns_model_scope(&scope)) else {
            return;
        };
        let catalog = match result {
            Ok(value) => value,
            Err(error) => return self.flash_status(error.to_string()),
        };
        dsh.fold_model_catalog(&catalog);
        let next = dsh.projected_model();
        if let Some(data) = crate::tui::model_editor::dsh_model_data_from(&catalog, next) {
            self.picker = Some(ModelPicker::new_dsh(data));
            self.flash_message(UiMessage::new("tui.dsh_select_model"));
        } else {
            self.flash_message(UiMessage::new("tui.dsh_no_models"));
        }
    }

    pub(super) fn dsh_model_selected(
        &mut self,
        scope: ModelScope,
        result: Result<SelectedModel, DshApiError>,
    ) {
        let Some(dsh) = self.dsh.as_mut().filter(|dsh| dsh.owns_model_scope(&scope)) else {
            return;
        };
        match result {
            Ok(selected) => {
                dsh.set_model_ids(&selected.provider, &selected.model);
                dsh.current_effort = selected.effort;
                self.flash_message(UiMessage::new("tui.dsh_model_selected"));
            }
            Err(error) => self.flash_status(error.to_string()),
        }
    }
}
