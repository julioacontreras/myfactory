-- «Send to production»: una task de tipo `release` lleva develop a main y
-- despliega en prod. Las tasks que entraron en una release quedan marcadas.
ALTER TABLE board_tasks ADD COLUMN kind text NOT NULL DEFAULT 'task'
    CHECK (kind IN ('task', 'release'));
ALTER TABLE board_tasks ADD COLUMN released_at timestamptz;
