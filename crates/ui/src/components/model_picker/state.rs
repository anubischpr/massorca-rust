//! The model picker's rules without a window: the choice, the favourites, the rail view, the
//! search and the highlighted row. The popover in `model_picker.rs` draws them.

use gpui::SharedString;

use crate::components::agent_icon::AgentKind;

use super::reasoning_slider::AgentBrand;

/// Whether an agent can serve models right now; the rail says why in its tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentAvailability {
    Ready,
    SignedOut,
    Missing,
}

/// Whether an agent's model list has loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelList {
    Loaded,
    Loading,
    Failed,
}

/// One model the picker offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    pub id: SharedString,
    pub name: SharedString,
    /// Reasoning levels in order ("Low" to "Max"); empty when the model has none.
    pub efforts: Vec<SharedString>,
    /// The level taken when the model is chosen and the previous level is not offered.
    pub default_effort: usize,
    /// Whether the model offers Fast speed.
    pub fast: bool,
    /// Why the model takes no Fast speed when its agent says why; the Fast segment names it on hover.
    pub fast_reason: Option<SharedString>,
}

/// One agent or provider and its models.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentOption {
    pub kind: AgentKind,
    pub availability: AgentAvailability,
    pub list: ModelList,
    pub models: Vec<ModelOption>,
    /// The brand colours the agent's Marketplace listing gives, which fill its reasoning slider.
    pub brand: Option<AgentBrand>,
    /// Why the agent's model listing failed, when it did; the picker shows it under the agent's rows.
    pub listing_reason: Option<SharedString>,
}

/// The chosen model, reasoning level and speed; what the trigger shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub model: SharedString,
    /// Index into the model's levels; `None` when the model has none.
    pub effort: Option<usize>,
    pub fast: bool,
}

/// Which list the rail shows: the favourites or one agent's models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerView {
    Favourites,
    Agent(usize),
}

/// A model row: its agent and its position in that agent's list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowRef {
    pub agent: usize,
    pub model: usize,
}

/// The picker's rules without any window: the choice, favourites, the rail view, the
/// search and the highlighted row.
#[derive(Clone, Debug, PartialEq)]
pub struct PickerState {
    agents: Vec<AgentOption>,
    choice: Choice,
    favourites: Vec<SharedString>,
    view: PickerView,
    query: String,
    expanded: bool,
    highlight: usize,
    unset_highlighted: bool,
    no_agents_installed: bool,
    fast_reason: Option<SharedString>,
    /// The label of the choice that leaves model and effort to the owner; `None` offers no such choice.
    unset: Option<SharedString>,
    /// The agent shown while the model is unset or no agent offers it.
    agent: Option<usize>,
    fast_shown: bool,
    tooltip: Option<SharedString>,
}

impl PickerState {
    /// Rows an agent's list shows before "More models", and the `Mod+1` to `Mod+4` targets.
    pub const FEATURED_ROWS: usize = 4;

    /// Starts on the agent that offers the chosen model, or on favourites when none does.
    pub fn new(agents: Vec<AgentOption>, choice: Choice) -> Self {
        let view = agents
            .iter()
            .position(|agent| agent.models.iter().any(|model| model.id == choice.model))
            .map_or(PickerView::Favourites, PickerView::Agent);
        Self {
            agents,
            choice,
            favourites: Vec::new(),
            view,
            query: String::new(),
            expanded: false,
            highlight: 0,
            unset_highlighted: false,
            no_agents_installed: false,
            fast_reason: None,
            unset: None,
            agent: None,
            fast_shown: true,
            tooltip: None,
        }
    }

    /// Offers a choice that leaves model and effort unset, shown on the trigger as `label`. A model chosen
    /// afterwards leaves its level unset too, unless the previous level carries over.
    pub fn with_unset(mut self, label: SharedString) -> Self {
        self.unset = Some(label);
        self
    }

    pub fn unset_label(&self) -> Option<&SharedString> {
        self.unset.as_ref()
    }

    /// Hides the Standard or Fast switch, for an owner that sets no speed.
    pub fn without_fast(mut self) -> Self {
        self.fast_shown = false;
        self
    }

    pub fn fast_shown(&self) -> bool {
        self.fast_shown
    }

    /// The trigger's tooltip.
    pub fn with_tooltip(mut self, tooltip: SharedString) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    pub fn tooltip(&self) -> Option<&SharedString> {
        self.tooltip.as_ref()
    }

    /// Names the agent for a model that is unset or that no agent offers, and opens its list.
    pub fn set_agent(&mut self, agent: usize) -> bool {
        if agent >= self.agents.len() {
            return false;
        }
        self.agent = Some(agent);
        self.select_view(PickerView::Agent(agent));
        true
    }

    /// Clears model, level and speed on `agent`; refused when no unset choice is offered.
    pub fn choose_unset(&mut self, agent: usize) -> bool {
        if self.unset.is_none() || !self.set_agent(agent) {
            return false;
        }
        self.choice = Choice {
            model: SharedString::default(),
            effort: None,
            fast: false,
        };
        true
    }

    /// The agent of the chosen model, else the agent named for an unset or unoffered model.
    pub fn current_agent(&self) -> Option<usize> {
        self.locate(&self.choice.model)
            .map(|row| row.agent)
            .or(self.agent)
    }

    /// Why Fast is off on every model while the service does not offer it; the Fast segment names it on hover.
    pub fn fast_reason(&self) -> Option<&SharedString> {
        self.fast_reason.as_ref()
    }

    pub fn set_fast_reason(&mut self, reason: Option<SharedString>) {
        self.fast_reason = reason;
    }

    /// Starred models, in the order the user starred them.
    pub fn with_favourites(mut self, ids: Vec<SharedString>) -> Self {
        self.favourites = ids;
        self
    }

    /// Whether no agent is installed: the picker shows its quiet empty state instead of the agents.
    pub fn no_agents_installed(&self) -> bool {
        self.no_agents_installed
    }

    pub fn set_no_agents_installed(&mut self, none_installed: bool) {
        self.no_agents_installed = none_installed;
    }

    pub fn agents(&self) -> &[AgentOption] {
        &self.agents
    }

    pub fn choice(&self) -> &Choice {
        &self.choice
    }

    pub fn view(&self) -> PickerView {
        self.view
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn expanded(&self) -> bool {
        self.expanded
    }

    /// The label of the control under an agent's featured rows: it opens the rest of the list, or folds it back.
    pub fn fold_label(expanded: bool) -> &'static str {
        if expanded {
            "Fewer models"
        } else {
            "More models"
        }
    }

    pub fn highlight(&self) -> usize {
        self.highlight
    }

    pub fn favourites(&self) -> &[SharedString] {
        &self.favourites
    }

    pub fn is_favourite(&self, id: &str) -> bool {
        self.favourites
            .iter()
            .any(|favourite| favourite.as_ref() == id)
    }

    /// The row of a model id, across every agent.
    pub fn locate(&self, id: &str) -> Option<RowRef> {
        self.agents.iter().enumerate().find_map(|(agent, option)| {
            option
                .models
                .iter()
                .position(|model| model.id.as_ref() == id)
                .map(|model| RowRef { agent, model })
        })
    }

    pub fn model(&self, row: RowRef) -> Option<&ModelOption> {
        self.agents.get(row.agent)?.models.get(row.model)
    }

    pub fn current_model(&self) -> Option<&ModelOption> {
        self.model(self.locate(&self.choice.model)?)
    }

    /// The agent the chosen model belongs to; the first agent when the model is unknown.
    pub fn current_kind(&self) -> AgentKind {
        self.current_agent()
            .and_then(|agent| self.agents.get(agent))
            .or_else(|| self.agents.first())
            .map_or(AgentKind::Unknown, |agent| agent.kind)
    }

    /// The brand colours of the chosen model's agent, when its listing gives them.
    pub fn current_brand(&self) -> Option<&AgentBrand> {
        self.locate(&self.choice.model)
            .and_then(|row| self.agents.get(row.agent))
            .and_then(|agent| agent.brand.as_ref())
    }

    /// Whether the choice leaves model and effort to the owner, so the trigger reads the agent and the job's label.
    pub fn is_unset(&self) -> bool {
        self.unset.is_some() && self.choice.model.is_empty()
    }

    /// The model name and the reasoning level the trigger shows; the level is absent when the
    /// model has none. Unset, it shows the agent's name and the unset label.
    pub fn chip_labels(&self) -> (SharedString, Option<SharedString>) {
        let Some(model) = self.current_model() else {
            return match &self.unset {
                Some(label) if self.choice.model.is_empty() => {
                    (self.current_kind().label().into(), Some(label.clone()))
                }
                Some(_) => (format!("{} (not offered)", self.choice.model).into(), None),
                None => (SharedString::default(), None),
            };
        };
        let effort = self
            .choice
            .effort
            .and_then(|index| model.efforts.get(index).cloned());
        (model.name.clone(), effort)
    }

    /// The rows the list shows, in order. A search reads every agent; favourites read in
    /// starring order; an agent shows its featured rows until "More models".
    pub fn rows(&self) -> Vec<RowRef> {
        if !self.query.is_empty() {
            let needle = self.query.to_lowercase();
            let mut rows = Vec::new();
            for (agent, option) in self.agents.iter().enumerate() {
                let agent_matches = option.kind.label().to_lowercase().contains(&needle);
                for (model, item) in option.models.iter().enumerate() {
                    if agent_matches || item.name.to_lowercase().contains(&needle) {
                        rows.push(RowRef { agent, model });
                    }
                }
            }
            return rows;
        }
        match self.view {
            PickerView::Favourites => self
                .favourites
                .iter()
                .filter_map(|id| self.locate(id))
                .collect(),
            PickerView::Agent(agent) => {
                let count = self
                    .agents
                    .get(agent)
                    .map_or(0, |option| option.models.len());
                let shown = if self.expanded {
                    count
                } else {
                    count.min(Self::FEATURED_ROWS)
                };
                (0..shown).map(|model| RowRef { agent, model }).collect()
            }
        }
    }

    /// The row a `Mod+number` shortcut selects: the nth of the first four rows of the view.
    pub fn shortcut_row(&self, number: usize) -> Option<RowRef> {
        if !(1..=Self::FEATURED_ROWS).contains(&number) {
            return None;
        }
        self.rows().get(number - 1).copied()
    }

    pub fn highlighted_row(&self) -> Option<RowRef> {
        if self.unset_highlighted {
            return None;
        }
        self.rows().get(self.highlight).copied()
    }

    /// The agent whose unset row the list shows above its models, if any.
    pub fn unset_row_agent(&self) -> Option<usize> {
        match self.view {
            PickerView::Agent(agent) if self.unset.is_some() && self.query.is_empty() => {
                Some(agent)
            }
            _ => None,
        }
    }

    /// Whether the highlight is on the unset row, which sits above the first model.
    pub fn unset_highlighted(&self) -> bool {
        self.unset_highlighted
    }

    /// Moves the highlight by `delta` rows, stopping at the first and the last. The unset row,
    /// when shown, sits above the first model; Mod+n and favourites never count it.
    pub fn move_highlight(&mut self, delta: isize) {
        let has_unset = self.unset_row_agent().is_some();
        if self.unset_highlighted {
            if delta > 0 {
                self.unset_highlighted = false;
                self.highlight = 0;
                self.move_highlight(delta - 1);
            }
            return;
        }
        if has_unset && delta < 0 && (self.highlight as isize + delta) < 0 {
            self.unset_highlighted = true;
            return;
        }
        let last = self.rows().len().saturating_sub(1);
        self.highlight = (self.highlight as isize + delta).clamp(0, last as isize) as usize;
    }

    pub fn select_view(&mut self, view: PickerView) {
        self.view = view;
        self.expanded = false;
        self.highlight = 0;
        self.unset_highlighted = false;
    }

    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
        self.highlight = 0;
        self.unset_highlighted = false;
    }

    pub fn expand(&mut self) {
        self.expanded = true;
    }

    /// Folds an agent's list back to its featured rows, keeping the highlight on a shown row.
    pub fn collapse(&mut self) {
        self.expanded = false;
        self.highlight = self.highlight.min(Self::FEATURED_ROWS - 1);
    }

    /// Chooses a model. The reasoning level carries over when the model offers a level with
    /// the same name; otherwise the model's default. Fast stays only when the model offers it.
    pub fn select_model(&mut self, row: RowRef) -> bool {
        let Some(model) = self.model(row) else {
            return false;
        };
        let kept = self
            .choice
            .effort
            .and_then(|index| self.current_model()?.efforts.get(index).cloned());
        let effort = if model.efforts.is_empty() {
            None
        } else {
            let carried =
                kept.and_then(|name| model.efforts.iter().position(|level| *level == name));
            let default = model.default_effort.min(model.efforts.len() - 1);
            carried.or((self.unset.is_none()).then_some(default))
        };
        self.choice = Choice {
            model: model.id.clone(),
            effort,
            fast: self.choice.fast && model.fast,
        };
        // Without an unset choice the agent follows the model only, as before.
        if self.unset.is_some() {
            self.agent = Some(row.agent);
        }
        true
    }

    /// Chooses a reasoning level of the chosen model; `false` when there is no such level.
    pub fn select_effort(&mut self, index: usize) -> bool {
        let offered = self
            .current_model()
            .is_some_and(|model| index < model.efforts.len());
        if offered {
            self.choice.effort = Some(index);
        }
        offered
    }

    /// Chooses Standard or Fast speed; Fast needs a model that offers it.
    pub fn set_fast(&mut self, fast: bool) -> bool {
        let supported = self.current_model().is_some_and(|model| model.fast);
        if fast && !supported {
            return false;
        }
        self.choice.fast = fast;
        true
    }

    /// Stars a model, or removes its star.
    pub fn toggle_favourite(&mut self, id: &str) {
        match self
            .favourites
            .iter()
            .position(|favourite| favourite.as_ref() == id)
        {
            Some(index) => {
                self.favourites.remove(index);
            }
            None => self.favourites.push(SharedString::from(id.to_owned())),
        }
    }
}

/// Fixtures shared by the picker's tests: two agents, one with levels, Fast and a model without
/// levels, and one that is signed out.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;

    pub(crate) fn model(
        id: &str,
        name: &str,
        efforts: &[&str],
        default: usize,
        fast: bool,
    ) -> ModelOption {
        ModelOption {
            id: id.to_owned().into(),
            name: name.to_owned().into(),
            efforts: efforts
                .iter()
                .map(|level| (*level).to_owned().into())
                .collect(),
            default_effort: default,
            fast,
            fast_reason: None,
        }
    }

    pub(crate) fn agent(kind: AgentKind, models: Vec<ModelOption>) -> AgentOption {
        AgentOption {
            kind,
            availability: AgentAvailability::Ready,
            list: ModelList::Loaded,
            brand: None,
            listing_reason: None,
            models,
        }
    }

    /// The sample picker, with the first agent's listing failed: its reason shows under the agent's rows.
    pub(crate) fn sample_with_listing_reason() -> PickerState {
        let mut state = sample();
        state.agents[0].listing_reason =
            Some("Could not list models: the account is not signed in".into());
        state
    }

    pub(crate) fn sample() -> PickerState {
        let levels = ["Low", "Medium", "High", "Max"];
        let claude = agent(
            AgentKind::Claude,
            vec![
                model("opus", "Opus 5.5", &levels, 1, true),
                model("sonnet", "Sonnet 5", &levels[..3], 0, false),
                model("haiku", "Haiku 5.5", &[], 0, false),
                model("opus-old", "Opus 4.1", &levels, 2, false),
                model("sonnet-old", "Sonnet 4", &levels, 1, false),
                model("haiku-old", "Haiku 4", &[], 0, false),
            ],
        );
        let codex = agent(
            AgentKind::Codex,
            vec![model("gpt", "GPT-5 Codex", &["Low", "High"], 0, true)],
        );
        PickerState::new(
            vec![claude, codex],
            Choice {
                model: "opus".into(),
                effort: Some(1),
                fast: false,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::sample;
    use super::*;

    fn names(state: &PickerState) -> Vec<String> {
        state
            .rows()
            .into_iter()
            .filter_map(|row| state.model(row).map(|model| model.name.to_string()))
            .collect()
    }

    #[test]
    fn an_agent_shows_four_featured_rows_until_show_more() {
        let mut state = sample();
        assert_eq!(names(&state).len(), PickerState::FEATURED_ROWS);
        state.expand();
        assert_eq!(names(&state).len(), 6);
    }

    #[test]
    fn show_fewer_folds_the_list_back_and_keeps_the_highlight_on_a_shown_row() {
        let mut state = sample();
        state.expand();
        state.move_highlight(5);
        state.collapse();
        assert_eq!(names(&state).len(), PickerState::FEATURED_ROWS);
        assert_eq!(state.highlight(), PickerState::FEATURED_ROWS - 1);
    }

    #[test]
    fn the_fold_control_reads_more_models_until_the_list_is_expanded() {
        assert_eq!(PickerState::fold_label(false), "More models");
        assert_eq!(PickerState::fold_label(true), "Fewer models");
    }

    #[test]
    fn a_search_reads_every_agent_and_matches_names_and_agents_case_insensitively() {
        let mut state = sample();
        state.set_query("CODEX");
        assert_eq!(names(&state), vec!["GPT-5 Codex"]);
        state.set_query("opus");
        assert_eq!(names(&state), vec!["Opus 5.5", "Opus 4.1"]);
    }

    #[test]
    fn favourites_read_in_the_order_they_were_starred() {
        let mut state = sample();
        state.toggle_favourite("gpt");
        state.toggle_favourite("opus");
        state.select_view(PickerView::Favourites);
        assert_eq!(names(&state), vec!["GPT-5 Codex", "Opus 5.5"]);
        state.toggle_favourite("gpt");
        assert_eq!(names(&state), vec!["Opus 5.5"]);
    }

    #[test]
    fn mod_digits_select_the_first_four_rows_of_the_view() {
        let state = sample();
        assert_eq!(state.shortcut_row(1), state.locate("opus"));
        assert_eq!(state.shortcut_row(4), state.locate("opus-old"));
        assert_eq!(state.shortcut_row(5), None);
        assert_eq!(state.shortcut_row(0), None);
    }

    #[test]
    fn choosing_a_model_keeps_the_level_name_when_offered_else_takes_its_default() {
        let mut state = sample();
        let sonnet = state.locate("sonnet").unwrap();
        assert!(state.select_model(sonnet));
        assert_eq!(state.choice().effort, Some(1), "Medium carries over");
        let haiku = state.locate("haiku").unwrap();
        assert!(state.select_model(haiku));
        assert_eq!(
            state.choice().effort,
            None,
            "a model without levels has none"
        );
        let opus_old = state.locate("opus-old").unwrap();
        state.select_model(state.locate("opus").unwrap());
        state.select_effort(3);
        state.select_model(opus_old);
        assert_eq!(
            state.choice().effort,
            Some(3),
            "Max is offered, so it stays"
        );
    }

    #[test]
    fn a_fast_reason_is_kept_until_it_is_cleared_and_standard_stays_chosen() {
        let mut state = sample();
        assert_eq!(state.fast_reason(), None);
        state.set_fast_reason(Some("Fast mode needs a newer service.".into()));
        assert_eq!(
            state.fast_reason().map(|reason| reason.as_ref()),
            Some("Fast mode needs a newer service.")
        );
        assert!(!state.choice().fast, "Standard stays chosen");
        state.set_fast_reason(None);
        assert_eq!(state.fast_reason(), None);
    }

    #[test]
    fn fast_stays_only_on_models_that_offer_it() {
        let mut state = sample();
        assert!(state.set_fast(true));
        assert!(state.select_model(state.locate("sonnet").unwrap()));
        assert!(!state.choice().fast);
        assert!(!state.set_fast(true), "Sonnet has no Fast mode");
    }

    #[test]
    fn an_effort_outside_the_model_levels_is_refused() {
        let mut state = sample();
        assert!(!state.select_effort(9));
        assert_eq!(state.choice().effort, Some(1));
        state.select_model(state.locate("haiku").unwrap());
        assert!(!state.select_effort(0));
    }

    #[test]
    fn the_trigger_shows_the_model_and_only_a_level_the_model_has() {
        let mut state = sample();
        assert_eq!(
            state.chip_labels(),
            ("Opus 5.5".into(), Some("Medium".into()))
        );
        state.select_model(state.locate("haiku").unwrap());
        assert_eq!(state.chip_labels(), ("Haiku 5.5".into(), None));
    }

    #[test]
    fn the_highlight_stays_inside_the_visible_rows() {
        let mut state = sample();
        state.move_highlight(-1);
        assert_eq!(state.highlight(), 0);
        state.move_highlight(10);
        assert_eq!(state.highlight(), PickerState::FEATURED_ROWS - 1);
    }

    #[test]
    fn a_model_without_a_match_shows_no_rows() {
        let mut state = sample();
        state.set_query("zzz");
        assert!(state.rows().is_empty());
        assert_eq!(state.highlighted_row(), None);
    }

    #[test]
    fn no_agent_is_installed_only_when_the_owner_says_so() {
        let mut state = sample();
        assert!(!state.no_agents_installed());
        state.set_no_agents_installed(true);
        assert!(state.no_agents_installed());
    }

    const JOB: &str = "Picked from the job";

    fn unset_on(agent: usize) -> PickerState {
        let mut state = sample().with_unset(JOB.into());
        state.choose_unset(agent);
        state
    }

    #[test]
    fn an_unset_choice_names_the_agent_and_then_shows_the_job_label() {
        let state = unset_on(1);
        assert!(state.is_unset());
        assert_eq!(state.chip_labels(), ("Codex".into(), Some(JOB.into())));
        assert_eq!(state.current_agent(), Some(1));
        assert_eq!(state.current_kind(), AgentKind::Codex);
        assert_eq!(state.view(), PickerView::Agent(1));
    }

    #[test]
    fn choosing_unset_clears_the_model_effort_and_speed_and_keeps_the_agent() {
        let mut state = sample().with_unset(JOB.into());
        state.set_fast(true);
        assert!(state.choose_unset(0));
        assert_eq!(
            state.choice(),
            &Choice {
                model: SharedString::default(),
                effort: None,
                fast: false,
            }
        );
        assert_eq!(state.current_agent(), Some(0));
    }

    #[test]
    fn unset_is_refused_without_its_label_or_for_an_unknown_agent() {
        let mut plain = sample();
        assert!(!plain.choose_unset(0));
        assert_eq!(plain.choice().model, "opus");
        let mut state = sample().with_unset(JOB.into());
        assert!(!state.choose_unset(9));
        assert_eq!(state.choice().model, "opus");
    }

    #[test]
    fn with_unset_a_new_model_leaves_its_level_to_the_job_unless_one_carries_over() {
        let mut state = unset_on(0);
        state.select_model(state.locate("sonnet").unwrap());
        assert_eq!(state.choice().effort, None);
        state.select_effort(2);
        state.select_model(state.locate("opus").unwrap());
        assert_eq!(state.choice().effort, Some(2));
        assert_eq!(state.current_agent(), Some(0));
    }

    #[test]
    fn a_stored_model_the_agent_no_longer_offers_shows_as_not_offered() {
        let mut state = PickerState::new(
            sample().agents().to_vec(),
            Choice {
                model: "gpt-old".into(),
                effort: None,
                fast: false,
            },
        )
        .with_unset(JOB.into());
        state.set_agent(1);
        assert_eq!(state.chip_labels(), ("gpt-old (not offered)".into(), None));
        assert_eq!(state.current_kind(), AgentKind::Codex);
        assert!(
            state
                .rows()
                .iter()
                .all(|row| state.model(*row).is_some_and(|model| model.id != "gpt-old")),
            "the popover never offers it as a row"
        );
        assert_eq!(state.current_model(), None);
    }

    #[test]
    fn an_unoffered_model_stays_on_the_chip_until_another_is_chosen() {
        let mut state = PickerState::new(
            sample().agents().to_vec(),
            Choice {
                model: "gpt-old".into(),
                effort: None,
                fast: false,
            },
        )
        .with_unset(JOB.into());
        state.set_agent(1);
        state.select_view(PickerView::Agent(0));
        assert_eq!(state.chip_labels().0, "gpt-old (not offered)");
        state.select_model(state.locate("gpt").unwrap());
        assert_eq!(state.chip_labels().0, "GPT-5 Codex");
    }

    #[test]
    fn up_from_the_first_model_reaches_the_unset_row_and_down_leaves_it() {
        let mut state = unset_on(0);
        state.move_highlight(-1);
        assert!(state.unset_highlighted());
        assert_eq!(state.highlighted_row(), None);
        state.move_highlight(-1);
        assert!(state.unset_highlighted(), "the unset row is the top");
        state.move_highlight(1);
        assert!(!state.unset_highlighted());
        assert_eq!(state.highlighted_row(), state.locate("opus"));
    }

    #[test]
    fn without_unset_up_stops_on_the_first_model() {
        let mut state = sample();
        state.move_highlight(-1);
        assert!(!state.unset_highlighted());
        assert_eq!(state.highlight(), 0);
    }

    #[test]
    fn without_unset_a_vanished_model_shows_the_first_agent_as_before() {
        let mut state = sample();
        state.select_model(state.locate("gpt").unwrap());
        let agents: Vec<AgentOption> = state.agents()[..1].to_vec();
        let state = PickerState::new(agents, state.choice().clone());
        assert_eq!(state.current_agent(), None);
        assert_eq!(state.current_kind(), AgentKind::Claude);
    }

    #[test]
    fn without_unset_choosing_a_model_names_no_agent_of_its_own() {
        let mut state = sample();
        state.select_model(state.locate("gpt").unwrap());
        state.choice.model = "gone".into();
        assert_eq!(state.current_agent(), None);
        assert_eq!(state.current_kind(), AgentKind::Claude);
    }

    #[test]
    fn shortcuts_and_favourites_count_only_real_models_beside_the_unset_row() {
        let mut state = unset_on(0);
        assert_eq!(state.shortcut_row(1), state.locate("opus"));
        assert_eq!(state.highlighted_row(), state.locate("opus"));
        state.toggle_favourite("sonnet");
        state.select_view(PickerView::Favourites);
        assert_eq!(state.rows(), vec![state.locate("sonnet").unwrap()]);
    }

    #[test]
    fn with_no_options_set_an_empty_choice_reads_as_before() {
        let state = PickerState::new(
            sample().agents().to_vec(),
            Choice {
                model: SharedString::default(),
                effort: None,
                fast: false,
            },
        );
        assert_eq!(state.chip_labels(), (SharedString::default(), None));
        assert_eq!(state.view(), PickerView::Favourites);
        assert_eq!(state.current_kind(), AgentKind::Claude);
        assert!(state.fast_shown());
        assert_eq!(state.unset_label(), None);
        assert_eq!(state.tooltip(), None);
    }

    #[test]
    fn without_unset_an_unknown_model_keeps_the_empty_chip() {
        let blank = PickerState::new(
            sample().agents().to_vec(),
            Choice {
                model: "gone".into(),
                effort: None,
                fast: false,
            },
        );
        assert_eq!(blank.chip_labels(), (SharedString::default(), None));
        assert_eq!(blank.current_kind(), AgentKind::Claude);
    }

    #[test]
    fn speed_and_tooltip_are_the_owners_choice() {
        let state = sample();
        assert!(state.fast_shown());
        assert_eq!(state.tooltip(), None);
        let state = sample()
            .without_fast()
            .with_tooltip("Agent, model and effort".into());
        assert!(!state.fast_shown());
        assert_eq!(
            state.tooltip(),
            Some(&SharedString::from("Agent, model and effort"))
        );
    }
}
