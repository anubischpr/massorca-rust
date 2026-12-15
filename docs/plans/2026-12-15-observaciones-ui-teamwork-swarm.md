# Plan Swarm — Observaciones de UI, proyectos y Teamwork (2026-12-15)

Plan para ejecutar con `/massorca:swarm`. Resuelve 13 observaciones del dueño sobre el
escritorio (GPUI) y el modo Teamwork. Cada carril tiene propiedad de archivos disjunta
dentro de su ola. Las referencias `ruta:línea` se verificaron sobre la rama
`massorca-boost-massorca-plan-crea-2` (HEAD `29746f972`); lo no comprobado está marcado
**SIN VERIFICAR** y el carril debe confirmarlo antes de editar.

## Goal & Scope

**Objetivo:** cerrar las 13 observaciones con sus pruebas, sin regresiones en Swarm,
Teamwork ni en los composers.

**Fuera de alcance:** app Android (`mobile/`), rediseño de las pestañas Swarm/Teamwork,
cambios al flujo de aprobación de gates, y cualquier cambio a `parent_id` real de las
sesiones Teamwork (ver O11).

**Componentes afectados:** `crates/ui` (Composer, TaskList, TextField, SegmentedControl),
`crates/desktop` (session view, panel de trabajo, pantalla "+ Crear", sidebar, diálogos
de proyecto), `crates/server` (orquestación y routing), `crates/core-store`,
`crates/core-agents`, `crates/protocol`, `crates/client`, `crates/cli`,
`crates/core-git`, `crates/core-hosted-review`, `docs/`.

### Mapa observación → causa raíz → carril

| # | Observación | Causa raíz verificada | Carril |
|---|---|---|---|
| O1 | Sin tira de Teamwork sobre el composer | La tira de Swarm existe (`crates/desktop/src/shell/session_view.rs:534-596`, datos en `:766-785`); la de Teamwork nunca se construyó. El destino ya existe sin uso: `Shell::open_teamwork_work_panel` (`work_panel_teamwork.rs:264`, `#[expect(dead_code)]`). El escritorio no sabe qué sesión invocó el run: `OrchestrationRun` (`crates/protocol/src/methods/orchestration.rs:764`) no expone sesión | SW-03 + SW-05 |
| O2 | Tiras sobre el composer a 16 px | Swarm: `RADIUS_MD` (6 px) en `session_view.rs:558`. Tasks: `RADIUS_MD` en `crates/ui/src/components/task_list.rs:392` y `:440` | SW-01 + SW-05 |
| O3 | Falta "New session" en el menú contextual del proyecto | `ProjectContextAction` solo tiene 4 variantes (`workspace_dialogs.rs:140-146`, filas en `:880-908`, despacho en `:1042-1056`). El precedente de preselección es `Shell::open_new_chat` (`home_start.rs:510-536`) | SW-08 + SW-10 |
| O4 | "Toggle switch" en forma de píldora | El `Switch` ya es píldora (`crates/ui/src/components/switch.rs:356`, `RADIUS_FULL`; la captura del selector de rama lo confirma). La captura adjunta es el conmutador segmentado **Chat / Terminal**: `start_page.rs:566` usa `SegmentedStyle::Sunken` (`RADIUS_LG` pista, `RADIUS_SM` ítem, `segmented_control.rs:181-190`) | SW-01 |
| O5 | Tarjetas de Swarm/Teamwork a 16 px | No hay helper común; cada tarjeta arma `rounded(RADIUS_MD)` a mano. Swarm (`work_panel_swarm.rs`): 666, 738, 869, 984, 1185, 1426, 1522, 1583. Teamwork (`work_panel_teamwork.rs`): 526, 822, 1067, 1233, 1283, 1334, 1447, 1695, 1759, 1786, 1859, 1908, 2427 | SW-06 + SW-07 |
| O6 | Composer de "+ Crear" y sección host/proyecto/rama a 16 px | Composer: `RADIUS_XL` (12 px) en `crates/ui/src/components/composer/chrome.rs:1383`, compartido por todos los composers. Sección superior: `placement_card`, `rounded_t(RADIUS_LG)` (8 px) en `start_placement.rs:212` | SW-01 + SW-08 |
| O7 | Buscador de ramas en píldora; el scroll mueve todo el popover | `TextField` fija `RADIUS_MD` (`text_field.rs:1314`) sin opción de forma. Todo el contenido entra como un único cuerpo del `Popover`, cuyo cuerpo es el único contenedor con scroll (`popover.rs:437-448`); la lista (`home_start.rs:478-493`) no tiene `id`, alto máximo ni overflow | SW-01 + SW-08 |
| O8 | Solo se ven 3 adjuntos ("+3" no interactivo) | Tope en `visible_attachments` (`composer/policy.rs:703-709`): con 5 o más muestra 3 y un contador. El `+N` (`chrome.rs:988-997`) es un `div` sin id ni click. Es el mismo código en "+ Crear" (`start_page.rs:775`), sesión (`session_view.rs:1157`), panel de trabajo (`work_panel.rs:1218`) y Bot Teams (`teams/conference.rs:1396`) | SW-01 |
| O9 | No se pinta el icono del proyecto en "+ Crear" | El botón fija `IconName::Folder` (`home_start.rs:218-220`); `HomeFrame` (`:55-79`) no lleva icono. El desplegable sí lo resuelve (`model/workspace_flow.rs:64`) | SW-08 |
| O10 | "Add Project" sin opción GitHub con cuenta | `project.clone` existe en protocolo, servidor y CLI (`protocol/src/methods/projects.rs:24,67-80`; `server/src/features/projects.rs:373-396`; `core-git/src/clone.rs:30`) pero el escritorio no lo expone. Las cuentas existen (`marketplace.service.gh_accounts`, `hosted_services.rs:134-158`). Faltan: listar repos, cuenta en el clone, y cuenta por proyecto (`ProjectRow`, `core-store/src/projects.rs:41-52`) | SW-04 + SW-10 |
| O11 | Sesiones Teamwork como hijas de la invocadora | Deliberado: `start_teamwork_session` pasa `parent = None` (`core-agents/src/sessions.rs:900-933`) porque `Agents::stop` recorre `subtree(root)` y detener/rotar el Orquestador mataría a los workers (`docs/decisions/0259-teamwork-orchestration.md`). El sidebar solo anida por `parent_id` (`desktop/src/model/agent_sessions.rs:95-122`). La sesión invocadora no queda registrada de forma estable: la rotación borra su binding (`core-store/src/orchestration/mod.rs:452-469`) | SW-03 + SW-09 |
| O12 | Modelos/efforts mal elegidos y carga sin balancear | Ver "Defectos de routing" abajo | SW-02 |
| O13 | Tarjetas no colapsables | Teamwork ya tiene mecanismo genérico (`toggled_sections`, `work_panel_teamwork.rs:128`, `:168-176`) usado solo en "Tasks done" y en las tarjetas de milestone del Overview. Swarm colapsa solo el resumen (`summary_collapsed`, `work_panel_swarm.rs:111`, `:774-878`); la tarjeta Running (`:685-772`) no | SW-06 + SW-07 |

### Defectos de routing (O12), tal como está el código

Ruta: `crates/server/src/features/orchestration/dispatch.rs:694-750` →
`route_teamwork_worker` (`agent_routing/mod.rs:878-945`).

1. **La cuota pesa más que la carga.** `score_usage` (`mod.rs:1867`) suma 8 puntos por
   worker activo; una diferencia de cuota de 30-40 puntos entre kinds hace que el mismo
   kind gane hasta acumular unos 4 workers. Antigravity es Frontier (`mod.rs:53-57`) y
   no recibe penalización de capacidad.
2. **La carga es global y solo cuenta sesiones "working"** (más los dispatches aún sin
   sesión, `unlinked_dispatch_loads`, `dispatch.rs:723`). Antigravity declara
   `status.mechanism: "none"`, Claude reporta idle por hooks: los conteos no son
   comparables entre kinds. Efecto exacto en el run reportado: **SIN VERIFICAR**.
3. **Sin reserva.** Teamwork no toma `KindReservation` (`mod.rs:424`); el routing ocurre
   antes de insertar el dispatch (`dispatch.rs:601-765` vs `~:928`), así que despachos
   concurrentes ven la misma carga.
4. **Swarm sí acumula:** siembra `live_kind_counts()` e incrementa por asignación
   (`teams/swarm_dispatch.rs:402`, `:447`).
5. **Casi toda tarea sale Heavy.** Un brief de escritura con 3+ líneas o 450+ caracteres
   activa `multi_clause` (`mod.rs:311-316`, usado en `:342` y `:347`) → tier Heavy y effort high/xhigh.
6. **Las pistas no se guardan en la tarea.** `DispatchParams` ya acepta
   `kind`/`model`/`effort` (`protocol/src/methods/orchestration.rs:1330-1341`, ruta de
   kind explícito en `dispatch.rs:702`), pero `OrchestrationTaskRow`
   (`core-store/src/orchestration/tasks.rs:11`) no las tiene y el auto-dispatch del
   supervisor (`supervisor.rs:~2181`, `..Default::default()`) siempre enruta en automático.
7. **Antigravity puede quedar sin modelo** si el descubrimiento no lista modelos
   (**SIN VERIFICAR** en este host).

## Plan

Reglas para todos los carriles: `docs/WORKING-RULES.md` (Conventional Commits, sin
atribución de IA, ~400 líneas por commit, pruebas primero donde sean deterministas).
Radio de 16 px = token existente `RADIUS_2XL` (`crates/ui/src/tokens/generated.rs:1194`);
no crear tokens nuevos. Máximo 4 workers concurrentes.

Archivos compartidos de solo-añadir: `crates/protocol/tests/methods_json.rs`,
`crates/protocol/src/capabilities.rs` y `crates/protocol/tests/codes_capabilities.rs`
los tocan varios carriles (SW-02b, SW-03, SW-04). Cada carril añade su bloque al final;
el coordinador integra esos `bring-back` de uno en uno y resuelve ahí el conflicto. Las
migraciones son un archivo cada una (`crates/core-store/migrations/NNNN-*.sql`): el
coordinador reparte los números antes de lanzar la ola 1.

### Ola 1 — cimientos (4 carriles en paralelo, sin dependencias)

**SW-01 · Primitivas de `crates/ui`** — O2, O4, O6, O7, O8
Propiedad: `crates/ui/src/components/{composer.rs,composer/**,task_list.rs,text_field.rs,segmented_control.rs}`, `crates/ui/src/gallery/**`, `crates/ui/tests/**`.
1. Composer a 16 px: `chrome.rs:1383` `RADIUS_XL` → `RADIUS_2XL` (global; ver decisión D1).
   Revisar radios anidados (regla "radio del padre menos el padding", design-system §4.3).
2. Adjuntos: quitar el tope de `visible_attachments` (`policy.rs:703-709`) y el `+N`
   muerto (`chrome.rs:988-997`). La fila ya usa `flex_wrap`; añadirle `id`, alto máximo
   (≈3 filas de chips) y `overflow_y_scroll` para que muchos adjuntos no empujen el
   composer. Actualizar la prueba `policy.rs:841-842`; prueba GPUI nueva junto a
   `paste_image_and_external_paths…` (`composer.rs:2841`): 8 adjuntos, los 8 botones de
   quitar son alcanzables.
3. TaskList (presentación Composer): `task_list.rs:392` y `:440` → `RADIUS_2XL`.
4. `TextField::pill()`: constructor que cambia `text_field.rs:1314` a `RADIUS_FULL` y
   ajusta el padding horizontal. Prueba unitaria del radio.
5. Segmentado en píldora: `track_radius`/`item_radius` (`segmented_control.rs:181-190`)
   devuelven `RADIUS_FULL` para los tres estilos (se conservan rellenos y bordes de
   Outlined/Sunken). Se hace en `crates/ui` y no cambiando cada llamada a
   `.style(Pill)` para no tocar los 22 archivos de escritorio que otros carriles poseen. Actualizar la prueba `:672-676` y las capturas de galería.

**SW-02 · Routing de Teamwork (algoritmo)** — O12
Propiedad: `crates/server/src/features/agent_routing/**`, `crates/server/src/features/orchestration/dispatch.rs`. No edita `orchestration/mod.rs` (es de SW-03): la función de carga nueva y su prueba viven en `dispatch.rs` o en `agent_routing`.
1. Pruebas primero en `agent_routing/tests.rs`: (a) 5 asignaciones secuenciales con
   cuotas dentro de N puntos se reparten entre kinds; (b) un brief de planificador de
   varias líneas no es Heavy por longitud; (c) explorer/auditor de solo lectura →
   Lightweight/Balanced con effort low/medium.
2. Carga: en `route_teamwork_worker`, partir de `unlinked_dispatch_loads` (ya existe) y
   sumar los dispatches vivos **del run** que ya tienen sesión, por kind, más
   `live_kind_counts()`, en vez de `active_working_kind_counts`. Prueba: los dispatches
   enlazados cuentan.
3. Reserva: mantener `KindReservation` (o un candado por run) desde el routing hasta
   `CreateDispatch`.
4. Reparto: tope por kind dentro del run (ningún kind supera
   `ceil(max_parallel / kinds_elegibles)` mientras otro elegible esté por debajo de 90 %)
   y subir el peso por carga. El desempate sigue siendo `cmp_candidates` (`mod.rs:1735`).
5. Complejidad: `TaskProfile::assess` no debe disparar `multi_clause` por la longitud
   del brief de plan; dar reglas de tier propias a los roles `worker` y `explorer`.
6. Antigravity sin modelo: confirmar con `massorca agent models antigravity`; si la
   lista viene vacía, registrar el modelo como "predeterminado del CLI" en el dispatch
   en vez de dejarlo en blanco.
7. Decisión `docs/decisions/0260-teamwork-routing-balance.md`.

**SW-03 · Origen del run y padre de presentación** — backend de O1 y O11
Propiedad: `crates/core-store/src/orchestration/{runs.rs,mod.rs}` + migración nueva, `crates/core-store/src/agent_sessions.rs` (solo una consulta nueva), `crates/core-store/tests/orchestration.rs`, `crates/protocol/src/methods/{orchestration.rs,agents.rs}`, `crates/server/src/features/orchestration/{mod.rs,runs.rs,tasks.rs}`, la vista de sesión en `crates/server/src/features/agents.rs`, `crates/cli/src/agent*.rs` (salida de `agent tree`), y los literales de `OrchestrationRun` listados en el paso 2.
1. `orchestration_runs.origin_session_id`: se fija en `create_run` con la sesión
   invocadora. `calling_place` (`crates/cli/src/teamwork.rs:166-181`) envía terminal **o**
   sesión; cuando llega terminal, el servidor resuelve la sesión dueña con una consulta
   nueva por `agent_sessions.terminal_id` (la columna existe, la consulta no). Si la
   terminal no es de una sesión de agente, el origen queda en `None`. Nunca cambia al
   rotar.
2. Exponerlo en `OrchestrationRun`. Ese struct no deriva `Default`
   (`protocol/src/methods/orchestration.rs:763`): derivarlo y arreglar en esta misma ola
   los cinco literales — `server/src/features/orchestration/mod.rs:475`,
   `cli/src/orchestration/mod.rs:1650`, `desktop/src/model/work_panel.rs:1101`,
   `desktop/src/service/teamwork.rs:338,374`, `desktop/src/shell/work_panel_teamwork.rs:2624`.
3. Padre de presentación **calculado en la vista, sin columna nueva**: `AgentSessionRow`
   no deriva `Default` y tiene ~97 literales (`core-store/src/agent_sessions.rs:84`). Al
   construir la vista de sesión, unir `orchestration_dispatches.session_id` → run →
   `origin_session_id` y ponerlo en `AgentSession.display_parent_id` del protocolo (ese
   sí deriva `Default`, `protocol/src/methods/agents.rs:1255`). Cubre también a los
   Orquestadores rotados. `start_teamwork_session` no cambia de firma.
4. `parent_id` sigue en `None`: `subtree`, la cascada de `stop`, `bring-back` y los
   avisos de espera del padre no leen `display_parent_id`. Prueba nueva: detener la
   sesión origen no detiene a los workers. La prueba `sessions.rs:7712` se mantiene.
5. `agent tree` muestra los hijos de presentación, marcados como Teamwork.
6. Pruebas: store (migración + la rotación conserva el origen), `run_show` devuelve
   `origin_session_id`, la vista de sesión trae `display_parent_id`, JSON de protocolo.
7. Decisión `docs/decisions/0261-teamwork-display-parent.md` (complementa la 0259).

**SW-04 · Backend de proyectos desde GitHub** — backend de O10
Propiedad: `crates/protocol/src/methods/{projects.rs,hosted_services.rs}`, `crates/server/src/features/{projects.rs,hosted_services.rs,hosted_review.rs}`, `crates/core-hosted-review/**`, `crates/core-git/src/clone.rs`, `crates/core-store/src/projects.rs` + migración nueva, `crates/client/src/typed_calls.rs`, `crates/cli/src/{args.rs,project.rs}`.
1. `marketplace.service.gh_repos {host, login, query?, limit}`: lista repos de la cuenta
   (con paginación y búsqueda), junto a `gh_accounts` en
   `server/src/features/hosted_review.rs:273`. Nunca devuelve tokens.
2. `project.clone` acepta `account {host, login}` opcional y lo persiste.
3. Cuenta por proyecto: tabla `project_github_accounts (project_id → host, login)`
   siguiendo el patrón de `agent_account_choices` (`core-store/src/migrations.rs:239-245`,
   `agent_accounts.rs:107-141`). Se expone con métodos aparte
   (`project.github_account.get` / `.set`), **no** como campo de `Project`: ese struct no
   deriva `Default` (`protocol/src/methods/projects.rs:146`) y se construye literalmente
   en unos 40 archivos.
4. Aplicar la cuenta por invocación en el clone y en las operaciones git/gh del
   proyecto. **No** usar `gh_switch` (cambia el estado activo de todo el host y tiene
   carreras). Mecanismo propuesto, **SIN VERIFICAR**: token por invocación
   (`gh auth token --hostname H --user L`) inyectado como `GH_TOKEN` para `gh` y como
   helper de credenciales efímero para `git`. El primer paso del carril es un spike
   contra el `gh` instalado; si no es viable, publicar `[blocked]` con la alternativa.
   El token no se registra ni se persiste.
5. CLI: `massorca project clone --account host/login`, `massorca project github-account`.
6. Pruebas: `crates/server/tests/service/projects.rs`, `crates/core-git/src/clone.rs`,
   `crates/core-hosted-review/tests/`, `crates/protocol/tests/methods_json.rs:199-228`,
   `crates/cli/tests/command_coverage.rs:244-245`, store al estilo de
   `crates/core-store/tests/agent_accounts.rs`.
7. Decisión `docs/decisions/0262-project-github-account.md`; actualizar
   `docs/inventory/coverage.md:216` (SCM-02) y `docs/inventory/open-questions.md:239-241`.

### Ola 2 — escritorio y pistas por tarea (5 carriles; 4 a la vez, el quinto entra al liberarse un hueco)

**SW-02b · Pistas de kind/model/effort por tarea** — O12 · depende de SW-02, SW-03
Propiedad: `crates/core-store/src/orchestration/tasks.rs` + migración nueva, `crates/protocol/src/methods/orchestration.rs` (`RunTaskCreateParams` `:838` y la vista de tarea), `crates/server/src/features/orchestration/{tasks.rs,supervisor.rs}`, `crates/cli/src/orchestration/mod.rs`, prompt de Teamwork en `crates/server/src/features/workspace_commands.rs:180-199`.
1. Columnas opcionales `kind`, `model`, `effort` en la tarea; flags
   `--kind/--model/--effort` en `orchestration task-create`.
2. El auto-dispatch del supervisor (`supervisor.rs:~2181`) pasa las pistas de la tarea a
   `DispatchParams` en vez de `..Default::default()`.
3. Paso 4 del prompt de Teamwork: indicar al planificador cuándo fijar pistas y cuándo
   dejar el automático.
4. Pruebas: store, supervisor (una tarea con kind fijado no se enruta en automático) y
   CLI (`crates/cli/tests/command_coverage.rs`).

**SW-05 · Tiras sobre el composer** — O1, O2 · depende de SW-01, SW-03
Propiedad: `crates/desktop/src/shell/{session_view.rs,session_view_tests.rs}`, `crates/desktop/src/service/teamwork.rs`.
1. Llevar `origin_session_id` a `TeamworkSnapshot` (`service/teamwork.rs:25`, `:191`) y
   añadir la búsqueda sesión → run más reciente.
2. `SessionTeamworkLink` + `SessionFrame.teamwork_link`, poblados en `session_frame`
   junto al enlace de Swarm (`session_view.rs:766-785`).
3. Tira "Teamwork · <título>" con insignia de fase, contador de gates pendientes y
   chevron, justo después de la de Swarm; el click llama a `open_teamwork_work_panel`
   (el `#[expect(dead_code)]` de `work_panel_teamwork.rs:264` lo quita SW-06).
4. Tira de Swarm: `session_view.rs:558` → `RADIUS_2XL`; la de Teamwork nace igual.
5. Prueba gemela de `chat_swarm_link_keeps_work_panel_closed_until_clicked_then_opens_swarm_tab`
   (`session_view_tests.rs:1837`).

**SW-06 · Panel Teamwork** — O5, O13
Propiedad: `crates/desktop/src/shell/work_panel_teamwork.rs`, archivo nuevo `crates/desktop/src/shell/panel_card.rs` y su línea `mod panel_card;` en `crates/desktop/src/shell/mod.rs` (`:65-74`).
1. `panel_card(p) -> Div` (radio `RADIUS_2XL`, borde y fondo actuales) y aplicarlo a
   las 13 tarjetas listadas en O5. Las píldoras y pistas con `RADIUS_FULL` no cambian.
2. Colapsado con `toggled_sections` en todo lo que aún no lo tiene: Overview (Goal
   `:775`, Running `:2328`, "Action Required" `:726`, tareas sin asignar `:1280`,
   "Recent Board Activity" `:756`), Milestones (`milestone_card` `:1773`, caja sin
   asignar `:1754`), Gates (`render_gate_card` `:1428`, abierto por defecto si está
   Pending), Board (caja del composer `:1328`), Artifacts (vista previa `:1691`). Las
   funciones libres reciben el estado de colapso como parámetro.
3. Cabecera con el patrón de Swarm (`work_panel_swarm.rs:774-878`): fila clicable con
   `id`, `ChevronDown` colapsado / `ChevronUp` abierto, y además activable por teclado.
4. Quitar el `#[expect(dead_code)]` de `:264` cuando SW-05 lo use (coordinar por el Board).
5. Pruebas en el `mod tests` del archivo (`:2617`): valores por defecto y alternancia
   de cada clave.

**SW-07 · Panel Swarm** — O5, O13 · depende de SW-06 solo para `panel_card.rs`
Propiedad: `crates/desktop/src/shell/work_panel_swarm.rs`, `crates/desktop/src/shell/work_panel_tests.rs`.
1. Las 8 tarjetas de O5 usan `panel_card` (si SW-06 aún no lo publicó, usar
   `RADIUS_2XL` directo y migrar al helper en la integración).
2. Tarjeta Running (`:685-772`) colapsable, con un conjunto `running_collapsed` por
   misión igual que `summary_collapsed`. La tarjeta Goal (`:569`) recibe el mismo
   chevron por coherencia.
3. Pruebas de click-para-colapsar en `work_panel_tests.rs` (Swarm Running y una tarjeta
   de Teamwork).

**SW-08 · Pantalla "+ Crear"** — O3 (parte), O6, O7, O9 · depende de SW-01
Propiedad: `crates/desktop/src/shell/{home_start.rs,home_start_tests.rs,start_placement.rs,start_page.rs}`, `crates/desktop/src/model/home_start.rs`.
1. `placement_card`: `start_placement.rs:212` → `rounded_t(RADIUS_2XL)`. Comprobar la
   unión visual con el composer de 16 px (también en la página de inicio de workspace,
   que comparte la tarjeta).
2. Popover de ramas (`home_start.rs:326-495`): interruptores, leyendas y buscador a
   `Popover::pinned(…)` (precedente en `crates/ui/src/components/shortcut_list.rs:137`),
   envueltos en un único `div`: `pinned` acepta un solo elemento y una segunda llamada
   pisa la primera (`popover.rs:321`). El cuerpo es solo la lista. El buscador usa `TextField::pill()` (`home_start.rs:104`).
3. Icono del proyecto: `project_icon: Option<ProjectGlyph>` en `HomeFrame`, calculado
   en `home_frame` (`:675-693`); el botón pasa a `pill_with(project_mark(..))`. Se
   conserva `Folder` sin proyecto y `FolderX` para "No project".
4. Extraer `Shell::open_create_start_for_project(project_id)` de `open_new_chat`
   (`:510-536`) para que SW-10 lo llame.
5. Pruebas en `home_start_tests.rs`: icono emoji dentro de `home-start-project`
   (junto a `:408`); con 40 ramas, el scroll de la lista no mueve el interruptor
   (junto a `:479`); preselección por id de proyecto.

### Ola 3 — integración de escritorio (2 carriles + verificador)

**SW-09 · Anidado en el sidebar** — O11 · depende de SW-03
Propiedad: `crates/desktop/src/model/agent_sessions.rs`, `crates/desktop/src/shell/sidebar_session_rows_tests.rs`.
1. `rows_of` (`agent_sessions.rs:95-122`) anida por `parent_id`, y si es `None`, por
   `display_parent_id` cuando el destino está listado. Si la sesión origen está
   archivada u olvidada, los workers quedan en el nivel superior como hoy.
2. `can_bring_back` (`agent_sessions.rs:164`) y `place` (`:160`) se calculan hoy desde
   el padre **del árbol**, no desde `parent_id`: al anidar por `display_parent_id`
   ofrecerían bring-back en workers Teamwork. Exigir `session.parent_id.is_some()` en
   ambos. Prueba: una fila anidada por presentación no ofrece bring-back.
3. Pruebas: "una sesión de dispatch Teamwork se anida bajo la sesión origen del run" y
   "un Orquestador rotado se anida bajo el origen".

**SW-10 · Menú de proyecto y "Add from GitHub"** — O3, O10 · depende de SW-04, SW-08
Propiedad: `crates/desktop/src/shell/{workspace_dialogs.rs,workspace_dialog_views.rs,project_edit.rs,add_project_icon_tests.rs}`, `crates/desktop/src/model/project_add.rs`, `crates/desktop/src/service/{bridge.rs,hosted_services.rs}`.
1. `ProjectContextAction::NewSession` como primera fila del menú (`:880-908`) y su
   rama en `menu_chosen` (`:1042-1056`) que llama a `open_create_start_for_project`.
   Actualizar la aserción de filas en `project_edit.rs:930-971`.
2. Diálogo "Add a project" con selector de origen **Local folder | GitHub**
   (`workspace_dialog_views.rs:21-63`). En GitHub: selector de cuenta
   (`gh_accounts`, solo `signed_in`), buscador y lista de repos (`gh_repos`), carpeta
   de destino con Browse, icono, y "Clone and add". Estados: sin cuentas (enlace a la
   pantalla de cuentas), cargando, error, progreso y cancelación del clone
   (`docs/inventory/workspaces.md:156`).
3. `bridge.rs:678,701`: añadir las llamadas de clone y de listado de repos.
4. Edición de proyecto: fila "GitHub account" para cambiarla o quitarla.
5. Pruebas: modelo en `project_add.rs`; diálogo en `add_project_icon_tests.rs`.
6. Diseño de referencia: `docs/design/screens/workspaces-sessions.md:75-81`.

**SW-11 · Verificador (solo lectura)** — tras cada ola
`massorca swarm add verifier --role verifier --read-only`. Audita el diff integrado
contra este plan, corre los comandos de "Verification criteria", revisa que ninguna
tarjeta quedara con `RADIUS_MD` en los archivos listados, y que `parent_id` no cambió
para sesiones Teamwork.

**SW-12 · Documentación de diseño** — puede correr en la ola 3
Propiedad: `docs/design/{design-system.md,ds-rulings.md}`, `docs/design/components/**`.
Registrar los cambios de radio como dirección del dueño (§4.3: Composer, tiras sobre el
composer y tarjetas de Swarm/Teamwork a `radius.2xl`; pista segmentada y buscador de
ramas a `radius.full`).

```massorca-checklist
- [ ] SW-01 Primitivas ui: composer 16 px, adjuntos sin tope, TaskList 16 px, TextField::pill, segmentado en píldora
- [ ] SW-02 Routing Teamwork: carga por run, reserva, tope por kind, complejidad
- [ ] SW-03 origin_session_id del run y display_parent_id calculado en la vista
- [ ] SW-04 Backend GitHub: gh_repos, clone con cuenta, cuenta por proyecto
- [ ] Verificación ola 1
- [ ] SW-02b Pistas kind/model/effort por tarea
- [ ] SW-05 Tira de Teamwork sobre el composer y tiras a 16 px
- [ ] SW-06 Panel Teamwork: tarjetas a 16 px y colapsables
- [ ] SW-07 Panel Swarm: tarjetas a 16 px y Running colapsable
- [ ] SW-08 "+ Crear": radios, popover de ramas, icono de proyecto, preselección
- [ ] Verificación ola 2
- [ ] SW-09 Sidebar anida sesiones Teamwork bajo la sesión origen
- [ ] SW-10 "New session" en menú de proyecto y "Add from GitHub"
- [ ] SW-12 Documentación de diseño
- [ ] Verificación final y cierre de misión
```

## Tradeoffs & Risks

- **O11, padre real vs. padre de presentación.** Usar `parent_id` real es más simple
  pero reintroduce el riesgo que la decisión 0259 evitó: detener o rotar la sesión
  origen mataría a los workers, y `bring-back` trataría las ramas de worker como hijos
  delegados. El plan usa un campo aparte solo para presentación.
- **O12, tope por kind.** Repartir a la fuerza puede mandar una tarea a un kind con
  menos cuota. Por eso el tope solo aplica entre kinds elegibles por debajo de 90 %, y
  las pistas por tarea permiten al planificador fijar el kind.
- **O6, composer global a 16 px.** Cambia también los composers de sesión, panel de
  trabajo y Bot Teams. La alternativa (`Composer::radius()` solo en "+ Crear") dejaría
  tiras de 16 px sobre un composer de 12 px en la sesión.
- **O4, segmentado.** Hacer píldora los tres estilos afecta 22 archivos que usan
  `SegmentedControl` (ajustes, diálogos, selector de modelo). Es lo que pide "los
  toggle del sistema", pero hay que revisar las capturas de galería.
- **O8, adjuntos sin tope.** Muchos adjuntos agrandan el composer; el alto máximo con
  scroll lo limita.
- **O10, credenciales.** Es el carril de mayor riesgo: toca tokens. Nunca en logs,
  fixtures ni en el repositorio (`docs/WORKING-RULES.md`, Credenciales). El mecanismo
  por invocación está sin verificar; por eso empieza con un spike.
- **Migraciones.** SW-02b, SW-03 y SW-04 añaden una migración cada uno. El coordinador
  asigna los números antes de lanzar la ola 1 (ya hubo una renumeración: commit
  `cb6b03d27`).
- **Colisiones.** `work_panel_teamwork.rs:264` lo tocan SW-05 (uso) y SW-06 (atributo):
  lo edita solo SW-06. `panel_card.rs` lo crea SW-06 y lo consume SW-07.
- **Discrepancia con lo observado.** En esta rama "Tasks done" y las tarjetas de
  milestone del Overview de Teamwork ya colapsan; el resto no.

## Verification criteria

Por carril, solo las pruebas de su cambio; antes de cada integración:

```
cargo fmt --check
cargo clippy --workspace --all-targets
cargo test -p massorca-ui
cargo test -p massorca-desktop
cargo test -p massorca-server
cargo test -p massorca-core-store -p massorca-core-agents -p massorca-protocol -p massorca-cli
cargo test -p massorca-client -p massorca-core-git -p massorca-core-hosted-review
```

Comprobaciones observables en la app:
1. Una sesión que lanzó `/massorca:teamwork` muestra la tira "Teamwork · …" sobre el
   composer; el click abre la pestaña Teamwork del panel de trabajo.
2. Tiras de Swarm, Teamwork y Tasks, composer, sección host/proyecto/rama y todas las
   tarjetas de Swarm/Teamwork con esquinas de 16 px.
3. Click derecho en un proyecto → "New session" abre "+ Crear" con ese proyecto.
4. Chat / Terminal y los demás segmentados en píldora.
5. Selector de rama: buscador en píldora; al hacer scroll solo se mueve la lista.
6. Ocho imágenes adjuntas: las ocho visibles y eliminables en "+ Crear", sesión y Bot
   Teams.
7. El botón de proyecto en "+ Crear" pinta el icono propio del proyecto.
8. "Add a project" → GitHub → cuenta → repo → clona, registra, y el proyecto usa esa
   cuenta aunque la cuenta activa de `gh` sea otra.
9. Los workers de un run Teamwork aparecen anidados bajo la sesión invocadora; detener
   esa sesión no los detiene.
10. Un run de 5 tareas con dos o más kinds elegibles no asigna más de 3 al mismo kind;
    un explorer de solo lectura no recibe effort high.
11. Todas las tarjetas de Teamwork y la tarjeta Running de Swarm colapsan y expanden.

## Open decisions

Valores por defecto que el plan asume; el dueño puede cambiarlos antes de lanzar:

- **D1.** Composer a 16 px en **todos** los composers (no solo "+ Crear").
- **D2.** O4 se refiere al conmutador segmentado (Chat / Terminal), porque el `Switch`
  ya es píldora; se convierten en píldora **todos** los segmentados.
- **D3.** Adjuntos: mostrar todos con scroll, en vez de un "+N" que expanda.
- **D4.** O11 con padre de presentación (`display_parent_id`, calculado en la vista),
  sin tocar `parent_id`.
- **D5.** O12 incluye pistas `--kind/--model/--effort` por tarea además del arreglo del
  balanceo automático.
- **D6.** O10 lista repos con `gh` y aplica la cuenta por invocación; sin soporte para
  GitHub Enterprise más allá del `host` que ya devuelve `gh_accounts`.
