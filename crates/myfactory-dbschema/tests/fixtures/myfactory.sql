--
-- PostgreSQL database dump
--

\restrict 6vhOXZDdJRN0Ml6jxF7bTZFKBuqDw195I5XgRp1QOCEPaNk1BqXQVuwry6lfotG

-- Dumped from database version 17.12 (Debian 17.12-1.pgdg13+1)
-- Dumped by pg_dump version 17.12 (Debian 17.12-1.pgdg13+1)

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET transaction_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

--
-- Name: analyzer; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA analyzer;


--
-- Name: code; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA code;


--
-- Name: logs; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA logs;


--
-- Name: memory; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA memory;


--
-- Name: ship; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA ship;


--
-- Name: ticket; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA ticket;


--
-- Name: tracking; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA tracking;


--
-- Name: validation; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA validation;


SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: _sqlx_migrations; Type: TABLE; Schema: analyzer; Owner: -
--

CREATE TABLE analyzer._sqlx_migrations (
    version bigint NOT NULL,
    description text NOT NULL,
    installed_on timestamp with time zone DEFAULT now() NOT NULL,
    success boolean NOT NULL,
    checksum bytea NOT NULL,
    execution_time bigint NOT NULL
);


--
-- Name: analyses; Type: TABLE; Schema: analyzer; Owner: -
--

CREATE TABLE analyzer.analyses (
    id uuid NOT NULL,
    project_id uuid NOT NULL,
    status text NOT NULL,
    commit text DEFAULT ''::text NOT NULL,
    requested_by text DEFAULT ''::text NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    result jsonb,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    started_at timestamp with time zone,
    finished_at timestamp with time zone,
    pdf bytea,
    root text DEFAULT 'legacy'::text NOT NULL,
    CONSTRAINT analyses_status_check CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, 'succeeded'::text, 'failed'::text])))
);


--
-- Name: facts; Type: TABLE; Schema: analyzer; Owner: -
--

CREATE TABLE analyzer.facts (
    analysis_id uuid NOT NULL,
    part_path text NOT NULL,
    source_path text NOT NULL,
    facts jsonb NOT NULL,
    counts jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: rules_extractions; Type: TABLE; Schema: analyzer; Owner: -
--

CREATE TABLE analyzer.rules_extractions (
    id uuid NOT NULL,
    project_id uuid NOT NULL,
    module_id uuid NOT NULL,
    status text NOT NULL,
    requested_by text DEFAULT ''::text NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    commit text DEFAULT ''::text NOT NULL,
    cost_micros bigint DEFAULT 0 NOT NULL,
    report jsonb,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    started_at timestamp with time zone,
    finished_at timestamp with time zone,
    tokens_read bigint DEFAULT 0 NOT NULL,
    tokens_written bigint DEFAULT 0 NOT NULL,
    CONSTRAINT rules_extractions_status_check CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, 'succeeded'::text, 'failed'::text, 'blocked'::text, 'stopped'::text])))
);


--
-- Name: _sqlx_migrations; Type: TABLE; Schema: code; Owner: -
--

CREATE TABLE code._sqlx_migrations (
    version bigint NOT NULL,
    description text NOT NULL,
    installed_on timestamp with time zone DEFAULT now() NOT NULL,
    success boolean NOT NULL,
    checksum bytea NOT NULL,
    execution_time bigint NOT NULL
);


--
-- Name: plans; Type: TABLE; Schema: code; Owner: -
--

CREATE TABLE code.plans (
    id uuid NOT NULL,
    project_id uuid NOT NULL,
    status text NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    base_commit text DEFAULT ''::text NOT NULL,
    requested_by text DEFAULT ''::text NOT NULL,
    plan_markdown text DEFAULT ''::text NOT NULL,
    llm_settings jsonb DEFAULT '{}'::jsonb NOT NULL,
    cost_micros bigint DEFAULT 0 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    module_id uuid,
    module_name text DEFAULT ''::text NOT NULL,
    module_analysis jsonb,
    module_kind text DEFAULT ''::text NOT NULL,
    rules_commit text DEFAULT ''::text NOT NULL,
    tokens_read bigint DEFAULT 0 NOT NULL,
    tokens_written bigint DEFAULT 0 NOT NULL,
    planning_ms bigint DEFAULT 0 NOT NULL,
    request text DEFAULT ''::text NOT NULL,
    CONSTRAINT plans_status_check CHECK ((status = ANY (ARRAY['planning'::text, 'proposed'::text, 'running'::text, 'done'::text, 'failed'::text])))
);


--
-- Name: tasks; Type: TABLE; Schema: code; Owner: -
--

CREATE TABLE code.tasks (
    id uuid NOT NULL,
    plan_id uuid NOT NULL,
    project_id uuid NOT NULL,
    seq integer NOT NULL,
    title text NOT NULL,
    description text NOT NULL,
    files jsonb DEFAULT '[]'::jsonb NOT NULL,
    acceptance jsonb DEFAULT '[]'::jsonb NOT NULL,
    complexity text NOT NULL,
    depends_on integer[] DEFAULT '{}'::integer[] NOT NULL,
    status text NOT NULL,
    status_reason text DEFAULT ''::text NOT NULL,
    cycles integer DEFAULT 0 NOT NULL,
    profile text DEFAULT ''::text NOT NULL,
    model text DEFAULT ''::text NOT NULL,
    cost_micros bigint DEFAULT 0 NOT NULL,
    extra_budget_micros bigint DEFAULT 0 NOT NULL,
    commit text DEFAULT ''::text NOT NULL,
    changed_paths jsonb DEFAULT '[]'::jsonb NOT NULL,
    cancel_requested boolean DEFAULT false NOT NULL,
    queued_at timestamp with time zone,
    started_at timestamp with time zone,
    finished_at timestamp with time zone,
    tokens_read bigint DEFAULT 0 NOT NULL,
    tokens_written bigint DEFAULT 0 NOT NULL,
    program_ms bigint DEFAULT 0 NOT NULL,
    checks_ms bigint DEFAULT 0 NOT NULL,
    review_ms bigint DEFAULT 0 NOT NULL,
    integrate_ms bigint DEFAULT 0 NOT NULL,
    max_cycles integer DEFAULT 0 NOT NULL,
    CONSTRAINT tasks_complexity_check CHECK ((complexity = ANY (ARRAY['low'::text, 'medium'::text, 'high'::text]))),
    CONSTRAINT tasks_status_check CHECK ((status = ANY (ARRAY['proposed'::text, 'queued'::text, 'running'::text, 'verifying'::text, 'integrated'::text, 'blocked'::text, 'failed'::text, 'cancelled'::text, 'skipped'::text])))
);


--
-- Name: _sqlx_migrations; Type: TABLE; Schema: logs; Owner: -
--

CREATE TABLE logs._sqlx_migrations (
    version bigint NOT NULL,
    description text NOT NULL,
    installed_on timestamp with time zone DEFAULT now() NOT NULL,
    success boolean NOT NULL,
    checksum bytea NOT NULL,
    execution_time bigint NOT NULL
);


--
-- Name: collections; Type: TABLE; Schema: logs; Owner: -
--

CREATE TABLE logs.collections (
    project_id uuid NOT NULL,
    module_id uuid NOT NULL,
    module text DEFAULT ''::text NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    last_ts timestamp with time zone,
    last_fetch timestamp with time zone,
    last_error text DEFAULT ''::text NOT NULL
);


--
-- Name: log_lines; Type: TABLE; Schema: logs; Owner: -
--

CREATE TABLE logs.log_lines (
    id bigint NOT NULL,
    project_id uuid NOT NULL,
    module_id uuid,
    module text DEFAULT ''::text NOT NULL,
    source text NOT NULL,
    source_id text DEFAULT ''::text NOT NULL,
    container text DEFAULT ''::text NOT NULL,
    ts timestamp with time zone NOT NULL,
    level text NOT NULL,
    tracking_id text,
    operation text,
    message text DEFAULT ''::text NOT NULL,
    fields jsonb DEFAULT '{}'::jsonb NOT NULL,
    line_hash text NOT NULL,
    received_at timestamp with time zone DEFAULT now() NOT NULL,
    raw text,
    CONSTRAINT log_lines_source_check CHECK ((source = ANY (ARRAY['validation'::text, 'deploy'::text])))
);


--
-- Name: log_lines_id_seq; Type: SEQUENCE; Schema: logs; Owner: -
--

ALTER TABLE logs.log_lines ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME logs.log_lines_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);


--
-- Name: _sqlx_migrations; Type: TABLE; Schema: memory; Owner: -
--

CREATE TABLE memory._sqlx_migrations (
    version bigint NOT NULL,
    description text NOT NULL,
    installed_on timestamp with time zone DEFAULT now() NOT NULL,
    success boolean NOT NULL,
    checksum bytea NOT NULL,
    execution_time bigint NOT NULL
);


--
-- Name: modules; Type: TABLE; Schema: memory; Owner: -
--

CREATE TABLE memory.modules (
    id uuid NOT NULL,
    project_id uuid NOT NULL,
    name text NOT NULL,
    kind text NOT NULL,
    source_path text DEFAULT ''::text NOT NULL,
    analysis_id uuid,
    analysis jsonb,
    plan_markdown text DEFAULT ''::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    rules_commit text DEFAULT ''::text NOT NULL,
    rules_approved_by text DEFAULT ''::text NOT NULL,
    rules_approved_at timestamp with time zone,
    imported boolean DEFAULT false NOT NULL,
    CONSTRAINT modules_kind_check CHECK ((kind = ANY (ARRAY['frontend'::text, 'api'::text, 'service'::text])))
);


--
-- Name: project_values; Type: TABLE; Schema: memory; Owner: -
--

CREATE TABLE memory.project_values (
    project_id uuid NOT NULL,
    name text NOT NULL,
    is_secret boolean NOT NULL,
    value bytea NOT NULL,
    destination text DEFAULT ''::text NOT NULL,
    environment text DEFAULT ''::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    module_id uuid
);


--
-- Name: projects; Type: TABLE; Schema: memory; Owner: -
--

CREATE TABLE memory.projects (
    id uuid NOT NULL,
    name text NOT NULL,
    workspace_path text NOT NULL,
    graph_database text NOT NULL,
    pending_plan_markdown text,
    llm_settings jsonb DEFAULT '{}'::jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: worktrees; Type: TABLE; Schema: memory; Owner: -
--

CREATE TABLE memory.worktrees (
    id uuid NOT NULL,
    project_id uuid NOT NULL,
    mode text NOT NULL,
    path text NOT NULL,
    branch text,
    base_commit text NOT NULL,
    holder text NOT NULL,
    job_id text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    released_at timestamp with time zone,
    CONSTRAINT worktrees_check CHECK (((mode = 'write'::text) = (branch IS NOT NULL))),
    CONSTRAINT worktrees_mode_check CHECK ((mode = ANY (ARRAY['read'::text, 'write'::text])))
);


--
-- Name: _sqlx_migrations; Type: TABLE; Schema: ship; Owner: -
--

CREATE TABLE ship._sqlx_migrations (
    version bigint NOT NULL,
    description text NOT NULL,
    installed_on timestamp with time zone DEFAULT now() NOT NULL,
    success boolean NOT NULL,
    checksum bytea NOT NULL,
    execution_time bigint NOT NULL
);


--
-- Name: deploys; Type: TABLE; Schema: ship; Owner: -
--

CREATE TABLE ship.deploys (
    id uuid NOT NULL,
    project_id uuid NOT NULL,
    status text NOT NULL,
    requested_by text DEFAULT ''::text NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    commit text DEFAULT ''::text NOT NULL,
    host text DEFAULT ''::text NOT NULL,
    release text DEFAULT ''::text NOT NULL,
    log text DEFAULT ''::text NOT NULL,
    warnings jsonb DEFAULT '[]'::jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    started_at timestamp with time zone,
    finished_at timestamp with time zone,
    rollback_of uuid,
    env jsonb DEFAULT '{}'::jsonb NOT NULL,
    module_id uuid,
    module text DEFAULT ''::text NOT NULL,
    CONSTRAINT deploys_status_check CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, 'succeeded'::text, 'failed'::text])))
);


--
-- Name: runs; Type: TABLE; Schema: ship; Owner: -
--

CREATE TABLE ship.runs (
    id uuid NOT NULL,
    project_id uuid NOT NULL,
    status text NOT NULL,
    requested_by text DEFAULT ''::text NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    commit text DEFAULT ''::text NOT NULL,
    result jsonb,
    cost_micros bigint DEFAULT 0 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    started_at timestamp with time zone,
    finished_at timestamp with time zone,
    module_id uuid,
    tokens_read bigint DEFAULT 0 NOT NULL,
    tokens_written bigint DEFAULT 0 NOT NULL,
    CONSTRAINT runs_status_check CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, 'succeeded'::text, 'failed'::text])))
);


--
-- Name: _sqlx_migrations; Type: TABLE; Schema: ticket; Owner: -
--

CREATE TABLE ticket._sqlx_migrations (
    version bigint NOT NULL,
    description text NOT NULL,
    installed_on timestamp with time zone DEFAULT now() NOT NULL,
    success boolean NOT NULL,
    checksum bytea NOT NULL,
    execution_time bigint NOT NULL
);


--
-- Name: actions; Type: TABLE; Schema: ticket; Owner: -
--

CREATE TABLE ticket.actions (
    id bigint NOT NULL,
    project_id uuid NOT NULL,
    kind text NOT NULL,
    target_id uuid NOT NULL,
    payload text DEFAULT ''::text NOT NULL,
    status text NOT NULL,
    attempts integer DEFAULT 0 NOT NULL,
    next_at timestamp with time zone DEFAULT now() NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    step_id bigint NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT actions_kind_check CHECK ((kind = ANY (ARRAY['create_plan'::text, 'transition'::text, 'comment'::text]))),
    CONSTRAINT actions_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'done'::text, 'skipped'::text, 'failed'::text])))
);


--
-- Name: actions_id_seq; Type: SEQUENCE; Schema: ticket; Owner: -
--

ALTER TABLE ticket.actions ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME ticket.actions_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);


--
-- Name: cursor; Type: TABLE; Schema: ticket; Owner: -
--

CREATE TABLE ticket.cursor (
    id boolean DEFAULT true NOT NULL,
    step_id bigint NOT NULL,
    CONSTRAINT cursor_id_check CHECK (id)
);


--
-- Name: tickets; Type: TABLE; Schema: ticket; Owner: -
--

CREATE TABLE ticket.tickets (
    task_id uuid NOT NULL,
    project_id uuid NOT NULL,
    plan_id uuid NOT NULL,
    module_id uuid,
    issue_key text DEFAULT ''::text NOT NULL,
    url text DEFAULT ''::text NOT NULL,
    state text NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    category text DEFAULT 'new'::text NOT NULL,
    watch boolean DEFAULT true NOT NULL,
    CONSTRAINT tickets_state_check CHECK ((state = ANY (ARRAY['pending'::text, 'created'::text, 'failed'::text, 'deleted'::text])))
);


--
-- Name: _sqlx_migrations; Type: TABLE; Schema: tracking; Owner: -
--

CREATE TABLE tracking._sqlx_migrations (
    version bigint NOT NULL,
    description text NOT NULL,
    installed_on timestamp with time zone DEFAULT now() NOT NULL,
    success boolean NOT NULL,
    checksum bytea NOT NULL,
    execution_time bigint NOT NULL
);


--
-- Name: steps; Type: TABLE; Schema: tracking; Owner: -
--

CREATE TABLE tracking.steps (
    id bigint NOT NULL,
    project_id uuid,
    service text NOT NULL,
    job_id text,
    parent_step_id bigint,
    action text NOT NULL,
    status text NOT NULL,
    commit text,
    message text DEFAULT ''::text NOT NULL,
    details jsonb DEFAULT '{}'::jsonb NOT NULL,
    llm_purpose text,
    llm_profile text,
    llm_provider text,
    llm_model text,
    llm_input_tokens bigint,
    llm_output_tokens bigint,
    llm_cache_read_tokens bigint,
    llm_cost_micros_usd bigint,
    occurred_at timestamp with time zone DEFAULT now() NOT NULL,
    module_id uuid,
    llm_cache_write_tokens bigint,
    CONSTRAINT steps_status_check CHECK ((status = ANY (ARRAY['started'::text, 'progress'::text, 'succeeded'::text, 'failed'::text, 'blocked'::text])))
);


--
-- Name: steps_id_seq; Type: SEQUENCE; Schema: tracking; Owner: -
--

ALTER TABLE tracking.steps ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME tracking.steps_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);


--
-- Name: _sqlx_migrations; Type: TABLE; Schema: validation; Owner: -
--

CREATE TABLE validation._sqlx_migrations (
    version bigint NOT NULL,
    description text NOT NULL,
    installed_on timestamp with time zone DEFAULT now() NOT NULL,
    success boolean NOT NULL,
    checksum bytea NOT NULL,
    execution_time bigint NOT NULL
);


--
-- Name: validations; Type: TABLE; Schema: validation; Owner: -
--

CREATE TABLE validation.validations (
    id uuid NOT NULL,
    project_id uuid NOT NULL,
    module_ids uuid[] DEFAULT '{}'::uuid[] NOT NULL,
    status text NOT NULL,
    requested_by text DEFAULT ''::text NOT NULL,
    commit text DEFAULT ''::text NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    stage text DEFAULT ''::text NOT NULL,
    result jsonb,
    passed integer DEFAULT 0 NOT NULL,
    failed integer DEFAULT 0 NOT NULL,
    skipped integer DEFAULT 0 NOT NULL,
    cancel_requested boolean DEFAULT false NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    started_at timestamp with time zone,
    finished_at timestamp with time zone,
    CONSTRAINT validations_status_check CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, 'passed'::text, 'failed'::text, 'error'::text, 'cancelled'::text])))
);


--
-- Name: _sqlx_migrations _sqlx_migrations_pkey; Type: CONSTRAINT; Schema: analyzer; Owner: -
--

ALTER TABLE ONLY analyzer._sqlx_migrations
    ADD CONSTRAINT _sqlx_migrations_pkey PRIMARY KEY (version);


--
-- Name: analyses analyses_pkey; Type: CONSTRAINT; Schema: analyzer; Owner: -
--

ALTER TABLE ONLY analyzer.analyses
    ADD CONSTRAINT analyses_pkey PRIMARY KEY (id);


--
-- Name: facts facts_pkey; Type: CONSTRAINT; Schema: analyzer; Owner: -
--

ALTER TABLE ONLY analyzer.facts
    ADD CONSTRAINT facts_pkey PRIMARY KEY (analysis_id, part_path);


--
-- Name: rules_extractions rules_extractions_pkey; Type: CONSTRAINT; Schema: analyzer; Owner: -
--

ALTER TABLE ONLY analyzer.rules_extractions
    ADD CONSTRAINT rules_extractions_pkey PRIMARY KEY (id);


--
-- Name: _sqlx_migrations _sqlx_migrations_pkey; Type: CONSTRAINT; Schema: code; Owner: -
--

ALTER TABLE ONLY code._sqlx_migrations
    ADD CONSTRAINT _sqlx_migrations_pkey PRIMARY KEY (version);


--
-- Name: plans plans_pkey; Type: CONSTRAINT; Schema: code; Owner: -
--

ALTER TABLE ONLY code.plans
    ADD CONSTRAINT plans_pkey PRIMARY KEY (id);


--
-- Name: tasks tasks_pkey; Type: CONSTRAINT; Schema: code; Owner: -
--

ALTER TABLE ONLY code.tasks
    ADD CONSTRAINT tasks_pkey PRIMARY KEY (id);


--
-- Name: tasks tasks_plan_id_seq_key; Type: CONSTRAINT; Schema: code; Owner: -
--

ALTER TABLE ONLY code.tasks
    ADD CONSTRAINT tasks_plan_id_seq_key UNIQUE (plan_id, seq);


--
-- Name: _sqlx_migrations _sqlx_migrations_pkey; Type: CONSTRAINT; Schema: logs; Owner: -
--

ALTER TABLE ONLY logs._sqlx_migrations
    ADD CONSTRAINT _sqlx_migrations_pkey PRIMARY KEY (version);


--
-- Name: collections collections_pkey; Type: CONSTRAINT; Schema: logs; Owner: -
--

ALTER TABLE ONLY logs.collections
    ADD CONSTRAINT collections_pkey PRIMARY KEY (project_id, module_id);


--
-- Name: log_lines log_lines_pkey; Type: CONSTRAINT; Schema: logs; Owner: -
--

ALTER TABLE ONLY logs.log_lines
    ADD CONSTRAINT log_lines_pkey PRIMARY KEY (id);


--
-- Name: _sqlx_migrations _sqlx_migrations_pkey; Type: CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory._sqlx_migrations
    ADD CONSTRAINT _sqlx_migrations_pkey PRIMARY KEY (version);


--
-- Name: modules modules_pkey; Type: CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.modules
    ADD CONSTRAINT modules_pkey PRIMARY KEY (id);


--
-- Name: modules modules_project_id_name_key; Type: CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.modules
    ADD CONSTRAINT modules_project_id_name_key UNIQUE (project_id, name);


--
-- Name: project_values project_values_scope_name; Type: CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.project_values
    ADD CONSTRAINT project_values_scope_name UNIQUE NULLS NOT DISTINCT (project_id, module_id, name);


--
-- Name: projects projects_graph_database_key; Type: CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.projects
    ADD CONSTRAINT projects_graph_database_key UNIQUE (graph_database);


--
-- Name: projects projects_name_key; Type: CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.projects
    ADD CONSTRAINT projects_name_key UNIQUE (name);


--
-- Name: projects projects_pkey; Type: CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.projects
    ADD CONSTRAINT projects_pkey PRIMARY KEY (id);


--
-- Name: worktrees worktrees_path_key; Type: CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.worktrees
    ADD CONSTRAINT worktrees_path_key UNIQUE (path);


--
-- Name: worktrees worktrees_pkey; Type: CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.worktrees
    ADD CONSTRAINT worktrees_pkey PRIMARY KEY (id);


--
-- Name: _sqlx_migrations _sqlx_migrations_pkey; Type: CONSTRAINT; Schema: ship; Owner: -
--

ALTER TABLE ONLY ship._sqlx_migrations
    ADD CONSTRAINT _sqlx_migrations_pkey PRIMARY KEY (version);


--
-- Name: deploys deploys_pkey; Type: CONSTRAINT; Schema: ship; Owner: -
--

ALTER TABLE ONLY ship.deploys
    ADD CONSTRAINT deploys_pkey PRIMARY KEY (id);


--
-- Name: runs runs_pkey; Type: CONSTRAINT; Schema: ship; Owner: -
--

ALTER TABLE ONLY ship.runs
    ADD CONSTRAINT runs_pkey PRIMARY KEY (id);


--
-- Name: _sqlx_migrations _sqlx_migrations_pkey; Type: CONSTRAINT; Schema: ticket; Owner: -
--

ALTER TABLE ONLY ticket._sqlx_migrations
    ADD CONSTRAINT _sqlx_migrations_pkey PRIMARY KEY (version);


--
-- Name: actions actions_pkey; Type: CONSTRAINT; Schema: ticket; Owner: -
--

ALTER TABLE ONLY ticket.actions
    ADD CONSTRAINT actions_pkey PRIMARY KEY (id);


--
-- Name: actions actions_step_id_kind_key; Type: CONSTRAINT; Schema: ticket; Owner: -
--

ALTER TABLE ONLY ticket.actions
    ADD CONSTRAINT actions_step_id_kind_key UNIQUE (step_id, kind);


--
-- Name: cursor cursor_pkey; Type: CONSTRAINT; Schema: ticket; Owner: -
--

ALTER TABLE ONLY ticket.cursor
    ADD CONSTRAINT cursor_pkey PRIMARY KEY (id);


--
-- Name: tickets tickets_pkey; Type: CONSTRAINT; Schema: ticket; Owner: -
--

ALTER TABLE ONLY ticket.tickets
    ADD CONSTRAINT tickets_pkey PRIMARY KEY (task_id);


--
-- Name: _sqlx_migrations _sqlx_migrations_pkey; Type: CONSTRAINT; Schema: tracking; Owner: -
--

ALTER TABLE ONLY tracking._sqlx_migrations
    ADD CONSTRAINT _sqlx_migrations_pkey PRIMARY KEY (version);


--
-- Name: steps steps_pkey; Type: CONSTRAINT; Schema: tracking; Owner: -
--

ALTER TABLE ONLY tracking.steps
    ADD CONSTRAINT steps_pkey PRIMARY KEY (id);


--
-- Name: _sqlx_migrations _sqlx_migrations_pkey; Type: CONSTRAINT; Schema: validation; Owner: -
--

ALTER TABLE ONLY validation._sqlx_migrations
    ADD CONSTRAINT _sqlx_migrations_pkey PRIMARY KEY (version);


--
-- Name: validations validations_pkey; Type: CONSTRAINT; Schema: validation; Owner: -
--

ALTER TABLE ONLY validation.validations
    ADD CONSTRAINT validations_pkey PRIMARY KEY (id);


--
-- Name: analyses_one_active_idx; Type: INDEX; Schema: analyzer; Owner: -
--

CREATE UNIQUE INDEX analyses_one_active_idx ON analyzer.analyses USING btree (project_id, root) WHERE (status = ANY (ARRAY['queued'::text, 'running'::text]));


--
-- Name: analyses_project_idx; Type: INDEX; Schema: analyzer; Owner: -
--

CREATE INDEX analyses_project_idx ON analyzer.analyses USING btree (project_id, created_at DESC);


--
-- Name: analyses_queue_idx; Type: INDEX; Schema: analyzer; Owner: -
--

CREATE INDEX analyses_queue_idx ON analyzer.analyses USING btree (created_at) WHERE (status = 'queued'::text);


--
-- Name: rules_extractions_module_idx; Type: INDEX; Schema: analyzer; Owner: -
--

CREATE INDEX rules_extractions_module_idx ON analyzer.rules_extractions USING btree (module_id, created_at DESC);


--
-- Name: rules_extractions_one_active_idx; Type: INDEX; Schema: analyzer; Owner: -
--

CREATE UNIQUE INDEX rules_extractions_one_active_idx ON analyzer.rules_extractions USING btree (module_id) WHERE (status = ANY (ARRAY['queued'::text, 'running'::text]));


--
-- Name: rules_extractions_project_idx; Type: INDEX; Schema: analyzer; Owner: -
--

CREATE INDEX rules_extractions_project_idx ON analyzer.rules_extractions USING btree (project_id);


--
-- Name: rules_extractions_queue_idx; Type: INDEX; Schema: analyzer; Owner: -
--

CREATE INDEX rules_extractions_queue_idx ON analyzer.rules_extractions USING btree (created_at) WHERE (status = 'queued'::text);


--
-- Name: plans_module_idx; Type: INDEX; Schema: code; Owner: -
--

CREATE INDEX plans_module_idx ON code.plans USING btree (module_id, created_at DESC) WHERE (module_id IS NOT NULL);


--
-- Name: plans_one_planning_idx; Type: INDEX; Schema: code; Owner: -
--

CREATE UNIQUE INDEX plans_one_planning_idx ON code.plans USING btree (module_id) WHERE (status = 'planning'::text);


--
-- Name: plans_project_idx; Type: INDEX; Schema: code; Owner: -
--

CREATE INDEX plans_project_idx ON code.plans USING btree (project_id, created_at DESC);


--
-- Name: plans_queue_idx; Type: INDEX; Schema: code; Owner: -
--

CREATE INDEX plans_queue_idx ON code.plans USING btree (created_at) WHERE (status = 'planning'::text);


--
-- Name: tasks_project_idx; Type: INDEX; Schema: code; Owner: -
--

CREATE INDEX tasks_project_idx ON code.tasks USING btree (project_id);


--
-- Name: tasks_queue_idx; Type: INDEX; Schema: code; Owner: -
--

CREATE INDEX tasks_queue_idx ON code.tasks USING btree (queued_at) WHERE (status = 'queued'::text);


--
-- Name: log_lines_dedup_idx; Type: INDEX; Schema: logs; Owner: -
--

CREATE UNIQUE INDEX log_lines_dedup_idx ON logs.log_lines USING btree (project_id, source, source_id, container, ts, line_hash);


--
-- Name: log_lines_module_idx; Type: INDEX; Schema: logs; Owner: -
--

CREATE INDEX log_lines_module_idx ON logs.log_lines USING btree (project_id, module_id, id DESC);


--
-- Name: log_lines_tracking_idx; Type: INDEX; Schema: logs; Owner: -
--

CREATE INDEX log_lines_tracking_idx ON logs.log_lines USING btree (project_id, tracking_id, ts) WHERE (tracking_id IS NOT NULL);


--
-- Name: log_lines_ts_idx; Type: INDEX; Schema: logs; Owner: -
--

CREATE INDEX log_lines_ts_idx ON logs.log_lines USING btree (ts);


--
-- Name: project_values_module_idx; Type: INDEX; Schema: memory; Owner: -
--

CREATE INDEX project_values_module_idx ON memory.project_values USING btree (module_id) WHERE (module_id IS NOT NULL);


--
-- Name: worktrees_active_expires_idx; Type: INDEX; Schema: memory; Owner: -
--

CREATE INDEX worktrees_active_expires_idx ON memory.worktrees USING btree (expires_at) WHERE (released_at IS NULL);


--
-- Name: worktrees_project_idx; Type: INDEX; Schema: memory; Owner: -
--

CREATE INDEX worktrees_project_idx ON memory.worktrees USING btree (project_id);


--
-- Name: deploys_module_idx; Type: INDEX; Schema: ship; Owner: -
--

CREATE INDEX deploys_module_idx ON ship.deploys USING btree (module_id, created_at DESC);


--
-- Name: deploys_one_active_idx; Type: INDEX; Schema: ship; Owner: -
--

CREATE UNIQUE INDEX deploys_one_active_idx ON ship.deploys USING btree (module_id) WHERE (status = ANY (ARRAY['queued'::text, 'running'::text]));


--
-- Name: deploys_project_idx; Type: INDEX; Schema: ship; Owner: -
--

CREATE INDEX deploys_project_idx ON ship.deploys USING btree (project_id, created_at DESC);


--
-- Name: deploys_queue_idx; Type: INDEX; Schema: ship; Owner: -
--

CREATE INDEX deploys_queue_idx ON ship.deploys USING btree (created_at) WHERE (status = 'queued'::text);


--
-- Name: runs_one_active_idx; Type: INDEX; Schema: ship; Owner: -
--

CREATE UNIQUE INDEX runs_one_active_idx ON ship.runs USING btree (project_id) WHERE (status = ANY (ARRAY['queued'::text, 'running'::text]));


--
-- Name: runs_project_idx; Type: INDEX; Schema: ship; Owner: -
--

CREATE INDEX runs_project_idx ON ship.runs USING btree (project_id, created_at DESC);


--
-- Name: runs_queue_idx; Type: INDEX; Schema: ship; Owner: -
--

CREATE INDEX runs_queue_idx ON ship.runs USING btree (created_at) WHERE (status = 'queued'::text);


--
-- Name: actions_pending_idx; Type: INDEX; Schema: ticket; Owner: -
--

CREATE INDEX actions_pending_idx ON ticket.actions USING btree (project_id, id) WHERE (status = 'pending'::text);


--
-- Name: tickets_project_idx; Type: INDEX; Schema: ticket; Owner: -
--

CREATE INDEX tickets_project_idx ON ticket.tickets USING btree (project_id, plan_id);


--
-- Name: tickets_watch_idx; Type: INDEX; Schema: ticket; Owner: -
--

CREATE INDEX tickets_watch_idx ON ticket.tickets USING btree (project_id) WHERE (watch AND (state = 'created'::text));


--
-- Name: steps_job_idx; Type: INDEX; Schema: tracking; Owner: -
--

CREATE INDEX steps_job_idx ON tracking.steps USING btree (job_id, id) WHERE (job_id IS NOT NULL);


--
-- Name: steps_module_idx; Type: INDEX; Schema: tracking; Owner: -
--

CREATE INDEX steps_module_idx ON tracking.steps USING btree (module_id, id DESC) WHERE (module_id IS NOT NULL);


--
-- Name: steps_project_id_idx; Type: INDEX; Schema: tracking; Owner: -
--

CREATE INDEX steps_project_id_idx ON tracking.steps USING btree (project_id, id DESC);


--
-- Name: steps_service_idx; Type: INDEX; Schema: tracking; Owner: -
--

CREATE INDEX steps_service_idx ON tracking.steps USING btree (service, id DESC);


--
-- Name: validations_one_active_idx; Type: INDEX; Schema: validation; Owner: -
--

CREATE UNIQUE INDEX validations_one_active_idx ON validation.validations USING btree (project_id) WHERE (status = ANY (ARRAY['queued'::text, 'running'::text]));


--
-- Name: validations_project_idx; Type: INDEX; Schema: validation; Owner: -
--

CREATE INDEX validations_project_idx ON validation.validations USING btree (project_id, created_at DESC);


--
-- Name: validations_queue_idx; Type: INDEX; Schema: validation; Owner: -
--

CREATE INDEX validations_queue_idx ON validation.validations USING btree (created_at) WHERE (status = 'queued'::text);


--
-- Name: facts facts_analysis_id_fkey; Type: FK CONSTRAINT; Schema: analyzer; Owner: -
--

ALTER TABLE ONLY analyzer.facts
    ADD CONSTRAINT facts_analysis_id_fkey FOREIGN KEY (analysis_id) REFERENCES analyzer.analyses(id) ON DELETE CASCADE;


--
-- Name: tasks tasks_plan_id_fkey; Type: FK CONSTRAINT; Schema: code; Owner: -
--

ALTER TABLE ONLY code.tasks
    ADD CONSTRAINT tasks_plan_id_fkey FOREIGN KEY (plan_id) REFERENCES code.plans(id) ON DELETE CASCADE;


--
-- Name: modules modules_project_id_fkey; Type: FK CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.modules
    ADD CONSTRAINT modules_project_id_fkey FOREIGN KEY (project_id) REFERENCES memory.projects(id) ON DELETE CASCADE;


--
-- Name: project_values project_values_module_id_fkey; Type: FK CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.project_values
    ADD CONSTRAINT project_values_module_id_fkey FOREIGN KEY (module_id) REFERENCES memory.modules(id) ON DELETE CASCADE;


--
-- Name: project_values project_values_project_id_fkey; Type: FK CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.project_values
    ADD CONSTRAINT project_values_project_id_fkey FOREIGN KEY (project_id) REFERENCES memory.projects(id) ON DELETE CASCADE;


--
-- Name: worktrees worktrees_project_id_fkey; Type: FK CONSTRAINT; Schema: memory; Owner: -
--

ALTER TABLE ONLY memory.worktrees
    ADD CONSTRAINT worktrees_project_id_fkey FOREIGN KEY (project_id) REFERENCES memory.projects(id) ON DELETE CASCADE;


--
-- Name: deploys deploys_rollback_of_fkey; Type: FK CONSTRAINT; Schema: ship; Owner: -
--

ALTER TABLE ONLY ship.deploys
    ADD CONSTRAINT deploys_rollback_of_fkey FOREIGN KEY (rollback_of) REFERENCES ship.deploys(id);


--
-- Name: steps steps_parent_step_id_fkey; Type: FK CONSTRAINT; Schema: tracking; Owner: -
--

ALTER TABLE ONLY tracking.steps
    ADD CONSTRAINT steps_parent_step_id_fkey FOREIGN KEY (parent_step_id) REFERENCES tracking.steps(id);


--
-- PostgreSQL database dump complete
--

\unrestrict 6vhOXZDdJRN0Ml6jxF7bTZFKBuqDw195I5XgRp1QOCEPaNk1BqXQVuwry6lfotG

