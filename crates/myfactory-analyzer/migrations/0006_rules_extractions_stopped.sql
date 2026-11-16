-- Una persona puede parar una extracción en cola o en marcha: queda 'stopped'.
ALTER TABLE rules_extractions DROP CONSTRAINT IF EXISTS rules_extractions_status_check;
ALTER TABLE rules_extractions ADD CONSTRAINT rules_extractions_status_check
    CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'blocked', 'stopped'));
