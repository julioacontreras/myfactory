-- Una ejecución puede generar los ficheros de un solo módulo (su Dockerfile y
-- su compose) además de poner al día los del proyecto. module_id NULL = todos.
ALTER TABLE runs ADD COLUMN module_id uuid;
