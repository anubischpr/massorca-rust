//! The Marketplace as plain data: catalogue items, hosts and agent accounts, behind a source trait
//! that the sample implements. No GPUI types here, so the rules test as Rust.

mod accounts;
mod agent_links;
mod bundled_skills;
mod catalogue;
mod extension_items;
mod extension_refusals;
mod host_target;
mod hosted_services;
mod import_folder;
mod install_details;
mod install_review;
mod installed_offers;
mod item_images;
mod item_page;
mod launch_settings;
mod package_problem;
mod package_settings;
mod program_reinstall;
mod program_update;
mod remove_review;
mod rollback_review;
mod run_log;
mod sample;
mod service_accounts;
mod service_source;
mod skill_placement;
mod skills;
mod source;
mod types;
mod your_apps;

pub use accounts::{
    AccountActivity, AccountView, TerminalSignIn, account_block, account_views, busy_refusal,
    connection_rows, import_outcome, import_update_sentence, terminal_sign_in,
};
pub use agent_links::{AgentLink, installed_agent_links};
pub use bundled_skills::{BundledAction, BundledRow, bundled_review_sentence, bundled_rows};
pub use catalogue::{count_line, counts, heading, intro, listed, no_match_text, status_word};
pub use extension_items::risk_word;
pub use extension_refusals::extension_refusal_text;
pub use host_target::HostTarget;
pub use hosted_services::{
    ConnectFields, HostedServicesView, ServiceAction, ServiceRow, ServicesState, connect_fields,
    service_row,
};
pub use import_folder::{
    CandidateFile, FolderField, ImportCandidate, ImportCandidates, MANUAL_PLACEHOLDER,
    candidate_for, folder_field,
};
pub use install_details::review_details;
pub use install_review::{ReviewOutcome, installer_runs, review_outcome};
pub use installed_offers::{RowOffers, row_offers};
pub use item_images::{ImageKey, ImageSlots};
pub use item_page::{
    CLI_REMOVAL_SENTENCE, ContributionGroup, PARTS, Part, absent_reason, advanced_rows,
    banner_palette_slot, banner_tag, contribution_groups, information, information_links,
    is_github_cli, offers_cli_removal, settings_rows, state_chip, uninstall_body,
    uninstall_body_for,
};
pub use launch_settings::{
    SECTION_TITLE, choice_of_option, clear_params, offered_for_field, option_id, set_params,
};
pub use package_problem::{
    PackageAction, ProblemAlert, ProblemTone, package_refusal, problem_alert,
};
pub use package_settings::{
    is_valid_secret_ref_name, parse_setting_input, setting_refusal_text, setting_text,
    split_settings, vault_secret_names,
};
pub use program_reinstall::{
    program_reinstall_details, program_reinstall_outcome, reinstallable_program,
};
pub use program_update::{
    ItemMenuId, item_menu, program_update_details, program_update_outcome, updatable_program,
};
pub use remove_review::{RemoveOutcome, remove_details, remove_outcome};
pub use rollback_review::{RollbackOutcome, rollback_details, rollback_outcome};
pub use run_log::{RunRow, run_log_text, run_row};
pub use sample::SampleMarketplaceSource;
pub use service_accounts::ServiceAccounts;
pub use service_source::{ServiceMarketplace, agent_snapshot};
pub use skill_placement::{
    ManagedRow, agent_label, detected_agents, managed_rows, place_review_sentence,
    plan_detail_lines, remove_review_sentence, result_sentence,
};
pub use skills::{
    RootRow, SkillRow, TrashRow, deletable_skill_ids, delete_guard_line, delete_plan_lines,
    delete_result_sentence, delete_review_sentence, purge_result_sentence, purge_review_sentence,
    root_rows, search_skills, skill_count_line, skill_rows, trash_rows,
};
pub use source::{MarketplaceSource, SourceError, UnavailableMarketplace};
pub use types::{
    AccountId, AccountState, AgentAccount, DEFAULT_AGENT_KEY, Host, HostId, HostState, ItemKind,
    ItemState, MarketplaceItem, MarketplaceItemId, MarketplaceSnapshot, SignInFlow, SignInStep,
};
pub use your_apps::{AppAction, AppRow, service_apps, skill_apps};
