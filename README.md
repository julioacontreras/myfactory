<p align="center"><img src="branding/logo.png" alt="MyFactory" width="520"></p>

A software factory that uses agents to:

* **Analyze existing code:** imports a zip or a git repository, analyzes it (languages, architecture, endpoints, duplicates, dependencies and vulnerabilities), produces a PDF audit report and proposes the modules.
* **Plan:** extracts the rules from the legacy code for a person to approve, and splits each module's plan into tasks, which a person also approves.
* **Generate:** one programmer per task writes the code in its own worktree; the verifier builds and runs the tests in a sandbox with no network, reviews the diff and integrates into main. Then the modules are tested by actually starting them.
* **Deploy:** prepares each module's Dockerfile, Docker Compose, NGINX and GitHub Actions, and publishes it to an EC2 instance over SSH, with rollback to the latest releases.
* **Maintain the code:** resolves the issues on the Jira board one at a time, pushes the changes to `develop`, deploys them to dev and sends a notification on Telegram.

![MyFactory architecture](branding/arquitectura.svg)

The application, on a project's Analyze page: the legacy code is brought in (zip or git repository), analyzed, and the modules proposed by the analysis are created.

![MyFactory Analyze page](branding/analyze.png)

## About

| Module | Description |
|---|---|
| `myfactory-memory` | Projects, modules, git workspace, encrypted values and secrets, and the graph in MyGraph |
| `myfactory-tracking` | Log of the steps of every service, and live progress |
| `myfactory-api` | REST API for the frontend |
| `frontend` | The factory's web interface |
| `myfactory-analyzer` | Static analysis, graph of `legacy/`, vulnerabilities (Trivy), PDF audit report (Typst) and draft plan; proposes one module for each part it detects |
| `myfactory-code` | Planner, programmer and verifier with Claude, per module |
| `myfactory-llm` | LLM providers: Claude and local models |
| `myfactory-sandbox-proxy` | The only service with access to Docker; creates the sandbox containers |
| `myfactory-ship` | Generates each module's deployment files (Dockerfile, Docker Compose, NGINX and GitHub Actions) and deploys them to an EC2 instance over SSH |
| `myfactory-ticket` | Brings `myfactory-code` tasks to Jira: one ticket per approved task, moved and commented on as it progresses |
| `myfactory-validation` | Tests the `api` (REST) and `service` (gRPC) modules by starting them in the sandbox, on their own and connected |
| `myfactory-logs` | Stores the modules' logs with each request's `trackingId` |

## Deploying a project

1. Prepare an EC2 instance with Docker and the compose plugin. The SSH user must be able to use Docker (`docker` group). The security group opens port 22 to MyFactory and 8080 to whoever uses the application.
2. In Settings → Project values: `DEPLOY_HOST`, `DEPLOY_SSH_KEY` (marked as secret) and `DEPLOY_HOST_KEY` (the output of `ssh-keyscan <server>`). Optional: `DEPLOY_USER` (ubuntu), `DEPLOY_PORT` (22), `DEPLOY_PATH`, `DEPLOY_DOMAIN` (public domain with HTTPS from Let's Encrypt; its DNS must point to the EC2 instance and the security group must open 80 and 443) and `DEPLOY_BASIC_AUTH` (`user:password`, as a secret: the domain asks for it). With a domain, close port 8080: it lets anyone in without a password.
3. In Ship: **Generate** and then **Publish**. The application is available at `http://<server>:8080/`.

Frontend preview, without a server: in Ship, inside each frontend module, **Build preview**. `myfactory-validation` builds the current main commit in the sandbox (installs with outbound network and runs `npm run build` with no network) and leaves `dist/` in the `previews/` folder of the workspaces volume. The factory's NGINX serves it, read-only, at `http://<module>.<project>.localhost:8080/`: at the root, as when deployed. It is only the frontend files; there is no backend behind it.

Module environment variables: project values with target `deploy`. `NAME` goes to every module and `<module>.NAME` only to that one; they can be secrets. From the deployment history you can roll back to any of the last 5 releases.

`myfactory-ship` decrypts the SSH key with `secrets/age.key`. On Linux, the container (UID 10001) must be able to read it: `sudo chown 10001 secrets/age.key`.

## Jira

In Settings → Project values: `JIRA_URL` (`https://<company>.atlassian.net`), `JIRA_EMAIL`, `JIRA_API_TOKEN` (marked as secret; created at id.atlassian.com → Security → API tokens) and `JIRA_PROJECT_KEY`. The **Test connection** button in Settings checks the credentials and the project. Existing installations: run `scripts/setup.sh` (adds `TICKET_DB_PASSWORD`) and create the role with `docker compose exec postgres sh /docker-entrypoint-initdb.d/01-schemas.sh`.

Telegram notifications (Code → Ticket → Settings → Telegram): when a board task is resolved or blocked, a Telegram group is notified with the issue and the reason. Project values: `TELEGRAM_BOT_TOKEN` (secret; created with @BotFather → `/newbot`) and `TELEGRAM_CHAT_ID` (the group id, negative: add the bot to the group, write a message and look it up at `https://api.telegram.org/bot<token>/getUpdates`). The **Send test message** button checks it. Without these values nothing is sent, and a failed notification only shows up in the log.

GitHub (Code → Ticket → Settings → GitHub): the `GITHUB_TOKEN` project value (secret) is the token `myfactory-runner` uses to push the changes of external tasks and trigger the deployment actions. Fine-grained, with the project's repositories and `Contents` and `Actions` set to "Read and write"; or classic, with `repo` and `workflow`. **Test connection** tells you whose token it is and what it is missing. Without it, the runner uses whatever its machine has configured.

### Task board (Code → Ticket → Tasks)

The opposite of tickets: you add the `to-do` label to an issue in the Jira project and every 10 minutes (or with **Read Jira now**) MyFactory records it in "To do" and removes the label (if the task already existed and is not in progress, it goes back to "To do" and the flow starts again). From then on the task lives in MyFactory: nothing else is commented or moved in Jira. Tasks are resolved one at a time per project (To do → Doing → Done, or Blocked with the reason). "Resolve in" decides how:

- **internal**: a `myfactory-code` plan on the module whose name is one of the issue's labels (or the only module with approved rules), which is approved automatically.
- **external**: Claude Code in a folder on your machine (absolute path: a git repository or a folder containing several), with the host runner. Claude Code works in separate worktrees, on the `jira/<KEY>` branch from `origin/develop`: the original folders are not touched, whatever branch they are on. It uses the Claude Code subscription (no `ANTHROPIC_API_KEY`).

Repo instructions (Code → Ticket → Repo): a table of repository (the name of its folder) and instructions, for example “this repository does not accept pushes to `develop`: open a pull request”. The runner adds them to the Claude Code prompt of every external task that works in that repository.

```sh
scripts/install-runner.sh --allow ~/maia-projects --deploy --github-https
```

This installs it as a macOS service: it starts with the session and picks up tasks on its own (To do → Doing within a few seconds). The log is at `~/.myfactory-runner/runner.log`; `scripts/install-runner.sh --uninstall` removes it. To try it by hand: `cargo run --release -p myfactory-runner -- --allow ~/maia-projects`.

What it does when a task finishes depends on how it is started:

- With no flags: a commit on the `jira/<KEY>` branch of each changed repository (a WIP commit if it gets blocked). Nothing leaves the machine.
- `--push`: if it finished successfully, it brings the commits up to date with `origin/develop` and pushes them to `develop`. If any of them conflicts, none is pushed and the task stays in Blocked. Before starting it checks that it can reach the remote: if not (expired token or missing permissions), the task moves to Blocked without Claude Code doing any work.
- `--deploy` (includes `--push`): also deploys to dev every repository that has `.github/workflows/deploy-develop.yml`, with `gh`: it triggers the workflow (or follows the one the push starts on its own) and waits for it to finish, 30 minutes at most. If the deployment fails, the task stays in Blocked even though the code is already in `develop`.

If Claude Code finished successfully and only the push or the deployment failed, the work is not lost: the commit stays on the `jira/<KEY>` branch and the card's button changes to **Retry push**. Clicking it makes the runner pick up that branch and only push and deploy it, without running Claude Code again. For any other block, **Retry** starts from scratch.

If the base branch only accepts pull requests (GitHub rule "Changes must be made through a pull request"), the runner does not fail: it pushes the `jira/<KEY>` branch, opens a PR into `develop` (or reuses the one that exists) and the task ends in Done with the PR link in the result and in the Telegram notification. The deployment runs when someone merges it.

To push and deploy it uses the project's `GITHUB_TOKEN` (Ticket → Settings → GitHub); if the project does not have one, `--github-https` makes `git@github.com:` remotes go over HTTPS with the machine's `gh` account (the service does not see your terminal's SSH agent, and without one of the two the push fails with "Permission denied (publickey)"). `--base` replaces `develop` with another branch (and the workflow with `deploy-<branch>.yml`). `--allow` limits the folders it can work in (by default, `$HOME`). The result, with what was pushed and deployed, shows up in the task and in the Telegram notification. Each card's **Logs** button shows live what it is doing: what Claude Code says, the commands it runs, the files it touches, and the commit, the push and the deployment. If the runner stops sending signals for 15 minutes, the task moves to Blocked; from the board it can be put back in To do.

**Send to production** (Ticket → Tasks, external boards): sends everything in Done that has not gone out yet. It creates a `RELEASE-…` card that the runner (it needs `--deploy`) resolves without Claude Code: in every repository it brings `origin/develop` into `origin/main` (fast-forward, or a merge if `main` has commits of its own; with a conflict nothing is pushed and the card stays in Blocked) and launches `deploy-production.yml` with `gh`, waiting for it to finish. A repository whose `main` was already up to date is only redeployed if its last production run did not succeed. When it ends, the tasks that went out show **in production**. `--prod-branch` and `--prod-workflow` replace `main` and `deploy-production.yml`.

## Verifier and logs

Verifier page (below Ship): **Verify all**, or **Verify** on a module. `myfactory-validation` copies main to the sandbox, builds each `api` and `service`, starts them on an internal network of their own for the validation (no internet access) and a probe sends them real requests with cases derived from their rules, without AI: minimal request, invalid input, key that does not exist, rules checked against the request, and each `api`'s OpenAPI. Phases: `schema` (each service's tables, according to its IR and its vocabulary, against the approved split of each database; warnings do not fail it), each module on its own, the `api` modules with `<SERVICE>_GRPC_ADDR` pointing at their `service` modules, and the `api` modules with their `service` modules stopped (they must return a clean error).

The generated code writes JSON logs with one `trackingId` per request (header and gRPC metadata `x-tracking-id`): the `api` creates it if it does not arrive, passes it to its `service` modules and returns it in the response and in the error body. `myfactory-logs` stores the validation logs and, if **Deployment logs** is checked on the module, those of the deployed code (`myfactory-ship` fetches them over SSH every `LOGS_POLL_SECS`, 30 s). In Verifier, **Flow** shows which modules a case went through, how long each one took and where it failed. They are kept for `LOGS_RETENTION_DAYS` days (7).

Existing installations: run `scripts/setup.sh` (adds `VALIDATION_DB_PASSWORD` and `LOGS_DB_PASSWORD`) and create the roles with `docker compose exec postgres sh /docker-entrypoint-initdb.d/01-schemas.sh`. Modules generated before this phase do not write the `trackingId` until they are generated again.

## Projects and modules

A project's workspace is a single git repository:

- `legacy/<import>/`: each imported zip or fetched git repository (Analyze → Source). A repository is stored with its HTTPS URL, its branch and, if it is private, an access token encrypted with the connectors key (it is never shown again); fetching it copies its branch without history or `.git`, with the same filters and limits as a zip. Nobody writes there after the import.
- `<module>/`: one folder per module. If the module comes from an analysis, it is either migrated or imported:
  - Migrate: the folder starts empty; its rules are extracted from `legacy/`, approved, and the code is generated from them.
  - Import as is: the folder starts with a copy of its code from `legacy/` and keeps it. It has no rules and is not generated; only its Docker setup is prepared to deploy it with Ship.
- A module can also be imported without legacy (Code → Modules → **Import module**): the zip is its code and goes straight to `<module>/`, with no migration. Its folder is analyzed (the summary is stored on the module) and its Docker setup is prepared for Ship. It has no rules and is not generated.

Analyze has three tabs, with their progress drawn above them: Source (bring in the code), Analyze (the analysis and its report) and Code (the modules it proposes). A module is created from Analyze → Code (the analysis proposes it and the person gives it a name) or by hand from Code's Modules tab. Plan, Code and Tracking work on the module chosen in the selector. The agents read the whole repository, but only write in their module's folder.

| Component | What it does |
|---|---|
| `crates/myfactory-memory` | Projects, modules (`modules` table, their folder and their plan), git workspace (worktrees, integration, rollback), encrypted values and secrets, graph in MyGraph |
| `crates/myfactory-tracking` | Log of the steps of every service, and live progress |
| `crates/myfactory-analyzer` | Analysis queue for a folder (a `legacy/` import or a module); proposes one module for each part it detects, with its type and its plan: languages, modules and architecture, symbols and imports (tree-sitter), endpoints, duplicated code, accessibility and dependencies; vulnerabilities with Trivy, PDF report with Typst and draft plan; sends the graph to `myfactory-memory` |
| `crates/myfactory-code` | Plan and task queue, per module: the planner splits the module's plan into tasks that a person approves; one programmer per task in its worktree (confined tools, no terminal or network); the verifier runs the build and tests in the sandbox and reviews the diff; myfactory-memory integrates into main |
| `crates/myfactory-llm` | `LlmProvider` trait with neutral types and the adapters for Claude (Messages HTTP API and Claude Code subscription) and for OpenAI-compatible local models (`local`, the Student): prices, cost per call and model choice by purpose |
| `crates/myfactory-ship` | Deployment over SSH to an EC2 instance (releases, `docker compose up`, container checks) and the queue that generates the deployment files: a Dockerfile per module according to its type and its ecosystem (fixed templates; the LLM only fills in the data that cannot be inferred), Docker Compose with an NGINX gateway and a GitHub Actions workflow that builds the images; it does not touch files a person has edited |
| `crates/myfactory-ticket` | Jira tickets for the tasks: listens to Tracking, creates one ticket per approved task with its module as label, and moves and comments on it as it progresses; queue with retries, in order per project. Also the task board: picks up the issues with the `to-do` label and resolves them one at a time |
| `crates/myfactory-runner` | Host runner: resolves the board's external tasks with Claude Code in the local repositories; with `--deploy`, pushes the changes to `develop` and deploys them to dev |
| `crates/myfactory-validation` | Validation queue: cases from each module's IR (no LLM), build in the sandbox, modules on an internal `mfv-*` network and the probe (`probe`, the same image) with a dynamic gRPC client (`protox` + `prost-reflect`) and a REST one; phases on their own, connected and with the `service` modules down; sends each container's logs to `myfactory-logs` |
| `crates/myfactory-logs` | Logs of the projects' modules (validation and deployment), parsed from the `tracing` JSON, with their `trackingId`; query, flow of a `trackingId` (`GetFlow`), live view and retention |
| `crates/myfactory-sandbox` | Sandbox client shared by `myfactory-code` and `myfactory-validation`: Docker through the proxy, copy of the worktree and commands per ecosystem |
| `crates/myfactory-sandbox-proxy` | The only service with the Docker socket: it only allows creating unprivileged sandbox containers, with no network (except dependency installation with fixed commands, and the validations' internal `mfv-*` networks, with no outbound access) and with limits |
| `crates/myfactory-distill` | Own models ([docs/llm-plan.md](docs/llm-plan.md)): examples the factory has already validated (secret filter, duplicates, benchmark set aside per operation), frozen datasets in `MODELS_DIR`, Student versions, activate and roll back, job queue (`train` and `serve` for the host trainer; `evaluate` and `teacher` for `myfactory-code`) and the continuous learning loop. See [Own models](#own-models-the-student) |
| `trainer/` | Host trainer for the Student, in Python with MLX (the only component outside Rust): QLoRA with `mlx_lm.lora`, benchmark outputs and `mlx_lm.server` with the active version |
| `crates/myfactory-api` | REST API (axum) for the frontend, with OpenAPI at `/api/openapi.json` and progress over SSE |
| `crates/myfactory-proto`, `crates/myfactory-rpc` | gRPC contracts (`proto/`) and common gRPC utilities over UDS |
| `frontend` | Vite, React and Tailwind, in the style of the MyGraph family |

## Running with Docker

```sh
./scripts/setup.sh            # .env, age keys and sandbox images
# Put the Claude key in CLAUDE_KEY in .env (without it, rule extraction and Generate warn)
docker compose up -d --build
```

The application is available at <http://127.0.0.1:8080>. There is no authentication: the port only listens on `127.0.0.1`.

Rule extraction (`myfactory-analyzer` variables): `RULES_WORKERS` (modules at a time, 3 by default) and `RULES_PARALLEL_CHUNKS` (chunks of the same phase sent to the model at once, 2 by default; 1 = one at a time). With the Claude Code subscription, each concurrent call is a `claude` session: the maximum at once is the product of the two.

Sandbox (`myfactory-code` and `myfactory-validation`): `SANDBOX_MEMORY_MB` is the memory of each build and test container (6144 by default, the maximum `myfactory-sandbox-proxy` allows). Rust modules are built one at a time and without debug info: a large generated `service` does not fit otherwise. If a build runs out of memory (Docker stops it or rustc ends with SIGKILL), the task is blocked with that reason instead of going back to the programmer.

Before starting a task, `myfactory-code` checks that `SANDBOX_MIN_DISK_GB` (10 by default) are free on the Docker disk and `SANDBOX_MEMORY_MB` of memory on the machine. If not, it cleans up: the sandbox copies of tasks that are no longer running, the build cache and Docker's dangling images (at most every 10 minutes; what gets deleted is decided by `myfactory-sandbox-proxy`, never tagged images or volumes). If that is not enough, tasks wait in the queue with "waiting for resources: …" and start on their own when there is room. If the disk fills up mid-task, the task goes back to the queue instead of wasting cycles.

In addition, every `HYGIENE_MINUTES` (30 by default) `myfactory-code` deletes the sandbox copies of tasks that are no longer running and, if free disk drops below twice `SANDBOX_MIN_DISK_GB`, also cleans up Docker, before tasks have to wait. Builds run one at a time or several at once depending on the Docker machine's memory: as many as fit in it minus 2 GB, at `SANDBOX_MEMORY_MB` each (at least one; `SANDBOX_MAX_BUILDS` sets it by hand). Tasks keep writing code in parallel; what waits is the build. Sandbox and validation containers are removed with their anonymous volumes (the ones declared by the Postgres and Redis images), which used to be left orphaned.

Factory health: `GET /api/code/health` returns free disk and memory, running builds, tasks waiting for resources and since when, tasks blocked in the last 24 h because of the machine (out of memory or sandbox down), the last cleanup and the peak memory of the latest builds per ecosystem (read every 2 s while they run; lost when `myfactory-code` restarts), so `SANDBOX_MEMORY_MB` can be tuned with data. While a plan is generating, the plan panel shows a warning banner if a task has been waiting for resources for more than 30 minutes, if any was blocked because of the machine, if less than 1.5 times the required disk or memory is left, or if the build peak of any ecosystem goes above 90% of `SANDBOX_MEMORY_MB`.

Real legacy data: a `pg_dump -Fc` (or `-Ft`) copy with data uploaded in Database is stored outside git (`<workspaces>/data/<project>/`) and the validation uses it in the `legacy` phase: it restores it into each service's database, runs its `migration/<module>.sql`, compares the rows and replays the requests that read data. Maximum dump size: `DATABASE_DUMP_MAX_BYTES` (in `myfactory-api` and `myfactory-memory`, 5 GiB by default); maximum restore time: `VALIDATION_LEGACY_TIMEOUT_SECS` (`myfactory-validation`, 3600 s). The data is not anonymized.

## Own models (the Student)

A small local model (the Student) learns from Claude using the tasks the factory has already validated, and codes the simple tasks. Full plan in [docs/llm-plan.md](docs/llm-plan.md). There is a single Student for the whole factory: each project decides whether its tasks are used for training and whether the Student codes its tasks.

**First time** (installations that existed before `myfactory-distill`):

```sh
./scripts/setup.sh                    # adds DISTILL_DB_PASSWORD to .env
docker compose up -d postgres
docker compose exec postgres sh /docker-entrypoint-initdb.d/01-schemas.sh   # distill role and schema
docker compose up -d --build
```

**The trainer**, on the Mac (Apple Silicon), outside Docker: Docker on macOS cannot see the GPU. Details in [trainer/README.md](trainer/README.md).

```sh
python3 -m venv .venv-trainer
.venv-trainer/bin/pip install -r trainer/requirements.txt
.venv-trainer/bin/python trainer/trainer.py --serve
```

It asks `myfactory-api` for jobs every 15 s, trains with MLX and, with `--serve`, keeps `mlx_lm.server` running on `127.0.0.1:8090` with the active version. Datasets and adapters go in `models/` (`MODELS_DIR`), the same folder `myfactory-distill` mounts.

**Steps, on the project's Models page:**

1. **Use tasks for training** (`distill.collect`): each integrated task that only touches files in `src/ops/` (and their tests) is saved as an example, one per operation. Code from `legacy/` and data never go in.
2. **Save integrated tasks**: the same process for work already done (the result shows up in Tracking, `distill.backfill`).
3. **Freeze dataset**: the approved examples go to `models/datasets/dNNNN/` (training, validation and benchmark; the benchmark is set aside per operation).
4. **Test without training**: the base model answers the benchmark and `myfactory-code` checks it in the sandbox (build, tests and a test per rule, without AI). This is the baseline.
5. **Train**: QLoRA on the base model; the adapter is stored in `models/adapters/mNNNN/`. Then it is evaluated the same way.
6. **Activate** the version that beats the previous one on the benchmark. Rolling back means activating another one: adapters are not deleted.
7. For the Student to code: `LOCAL_LLM_URL=http://host.docker.internal:8090` in `.env`, `docker compose up -d myfactory-code` and **Student codes low tasks** (`distill.use_student`). It only takes `code_low` tasks on a single file in `src/ops/`; if the reviewer rejects it twice, it escalates to Claude. Diff review stays with Claude.

Below each plan's tasks, the **Teacher and Student** panel shows which part each one does and with which model. The Student's knowledge lives in its LoRA adapter: it only learns when a new version is trained on a new dataset.

Continuous learning (`myfactory-distill` variables): `DISTILL_MIN_NEW_EXAMPLES` (new approved examples needed to train automatically; 0 = never), `DISTILL_CHECK_MINUTES` (60) and `DISTILL_AUTO_PROMOTE` (`false`: a person activates).

## Development

```sh
# Postgres and MyGraph for the tests
docker run -d --name mf-pg-test -e POSTGRES_PASSWORD=admin -e POSTGRES_DB=myfactory -p 127.0.0.1:55432:5432 postgres:17
docker run -d --name mf-graph-test -p 127.0.0.1:56660:6660 julioacontreras/mygraph:0.4.0

# Rust: integration tests are skipped without these variables
export TEST_DATABASE_URL=postgres://postgres:admin@127.0.0.1:55432/myfactory
export TEST_MYGRAPH_ADDR=127.0.0.1:56660
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
# Build and start generated modules (slow): the generator and the validation probe
TEST_CARGO_BUILD=1 cargo test -p myfactory-codegen-rust -p myfactory-validation

# Frontend (with the API at 127.0.0.1:8000)
cd frontend && npm install && npm run dev
npm run gen:api    # regenerates the types from myfactory-api's OpenAPI
npm test
```

## Branding

Logo in [branding/](branding/): `logo.png` (silhouette and name) and `logo-mark.png` (silhouette only), with the blue → violet gradient. The app icons (favicon, apple-touch-icon and the header mark) are in [frontend/public/](frontend/public/) and are derived from `logo-mark.png`.
