-- Log de cada task del tablero: lo que va haciendo quien la resuelve
-- (myfactory-runner con Claude Code, o el plan de myfactory-code).
CREATE TABLE board_task_log (
    seq      bigserial PRIMARY KEY,
    task_id  uuid NOT NULL REFERENCES board_tasks (id) ON DELETE CASCADE,
    at       timestamptz NOT NULL DEFAULT now(),
    text     text NOT NULL
);

CREATE INDEX board_task_log_idx ON board_task_log (task_id, seq);
