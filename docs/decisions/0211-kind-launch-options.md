# 0211: Launch options of an agent kind, starting with the Antigravity Orchestrator

Status: accepted, 2026-12-01. Amends 0174 (standing launch settings).

## Context

The Antigravity CLI (agy 1.5.20) runs an Orchestrator with two models: a planner, which plans, makes design decisions
and reviews the result, and an executor, which carries out the plan. Its changelog says these are saved under
`"orchestrator"` in its `settings.json` and can be given per session with `--settings`, which is "for this session
only, never saved". The owner's machine accepted `--settings '{"orchestrator":{"planner":"gemini-4-neon-high"}}'` and
`{"orchestrator":{"executor":"gemini-4-hydrogen-high"}}`, and refused an object as a field value ("invalid value").
So each field is a full model id, with its level suffix, as `--model` takes it.

MassOrca keeps its own standing settings per kind (0174): a program, arguments and variables. The Orchestrator choices
are not a program or a variable, so they need a kind-declared place of their own, not code that names Antigravity.

## Decision

D1 Kind-declared launch options. A kind may declare `launch_settings`: a long `flag` that carries one JSON object (such
as `--settings`), a top-level `json_path` (such as `orchestrator`), up to eight `fields` (each with an `id`, a `label`
and a one-line `help`), and a `when_model_prefix`. A start whose model starts with the prefix gets the flag and one
argument, `{"<json_path>":{"<field id>":"<model id>"}}`, with only the fields the settings set, built with serde_json
and passed as one argv element. A start of any other model, or with no field set, gets no such argument.

D2 Where the values live. The values are the kind's standing settings (0174): one `options` map from field id to
model id, kept in the same sealed vault row. They are not secrets, and they are shown in full by `agent.settings.get`.
A change names fields by `options` and `remove_options`; the rest keeps its stored value, as `env` does.

D3 What is accepted. A field must be one the kind declares. A value must be a model id: a value of letters, digits,
`- _ . : /`, and it must be one the kind lists, that is its declared model choices or its last model listing, which
gives a row's id, its variants' ids, and each level of a grouped row as `<row id>-<level>`. A kind that was never listed
accepts no model field until it is listed. A refused change stores nothing.

D4 What is not done. MassOrca never writes the vendor's own settings file. A session started before a change keeps the
models it started with. (Amendment of 2026-12-03: a resumed session, automatic or asked for, now passes the argument
too, built from its kept model and effort and the current settings, since the vendor keeps `--settings` for one run
only.)

D5 Unconfirmed format. The vendor's parser accepts the full id with its level suffix (see Context), but no real
Orchestrator turn has yet shown that the planner and executor models are used as chosen. The owner will confirm this in
the vendor's status line. Until then the settings are a launch option, not a verified behaviour.

D6 Variants take their planner's levels. A grouped model (`discover.group_variants`) may declare `variant_planners`: for
each variant, the listed model whose levels it takes (its planner). The Antigravity Orchestrator's variants are Neon
(`gemini-4-neon`), Carbon (`gemini-4-carbon`) and a third variant whose planner is `claude-opus-5-5`. That mapping is
confirmed by the owner on 2026-12-01 from the vendor's menu (third entry). A variant takes its planner's label, so the
retired name "Argon" never shows, and a variant whose planner the listing does not name is left out. The Orchestrator
row opens a sub-menu of its variants; its bar shows the planner's levels from low to high, preselecting High when the
planner takes it, else its highest. A picked level is sent as the planner, `<planner>-<level>`, inside the one
`--settings` argument and over the saved planner, with no `--effort` flag. A level the listing does not name is not
sent, so the saved planner or the vendor's default applies. The session keeps the level as its effort, so a resumed
session shows it. A level picked on a running session is not sent to that session live.

## Consequences

- The Marketplace item for an agent kind with launch options shows its fields, each picked with the shared model picker.
- The CLI reads and changes them with `massorca agent settings show|set` (`--set FIELD=MODEL`, `--clear FIELD`).
- A new kind option needs a declaration, not code. Antigravity declares the Orchestrator planner and executor.
