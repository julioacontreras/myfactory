<p align="center"><img src="branding/logo.png" alt="MyFactory" width="520"></p>

Fábrica de software que, con agentes:

* **Analiza código existente:** importa un zip o un repositorio git, lo analiza (lenguajes, arquitectura, endpoints, duplicados, dependencias y vulnerabilidades), saca un informe de auditoría en PDF y propone los módulos.
* **Planifica:** extrae las reglas del código legacy para que una persona las apruebe y divide el plan de cada módulo en tareas, que también aprueba una persona.
* **Genera:** un programador por tarea escribe el código en su propio worktree; el verificador compila y pasa los tests en un sandbox sin red, revisa el diff e integra en main. Después se prueban los módulos arrancados de verdad.
* **Despliega:** prepara el Dockerfile, Docker Compose, NGINX y GitHub Actions de cada módulo y lo publica en una EC2 por SSH, con vuelta atrás a las últimas releases.
* **Mantiene el código:** resuelve los issues del tablero de Jira de uno en uno, sube los cambios a `develop`, los despliega en dev y avisa por Telegram.

![Arquitectura de MyFactory](branding/arquitectura.svg)

## Sobre

| Módulo | Descripción |
|---|---|
| `myfactory-memory` | Proyectos, módulos, workspace git, valores y secretos cifrados, y el grafo en MyGraph |
| `myfactory-tracking` | Registro de los pasos de todos los servicios y progreso en vivo |
| `myfactory-api` | API REST para el frontend |
| `frontend` | Interfaz web de la fábrica |
| `myfactory-analyzer` | Análisis estático, grafo de `legacy/`, vulnerabilidades (Trivy), informe de auditoría en PDF (Typst) y borrador de plan; propone un módulo por cada parte detectada |
| `myfactory-code` | Planificador, programador y verificador con Claude, por módulo |
| `myfactory-llm` | Proveedores de LLM: Claude y modelos locales |
| `myfactory-sandbox-proxy` | Único servicio con acceso a Docker; crea los contenedores del sandbox |
| `myfactory-ship` | Genera los ficheros de despliegue de cada módulo (Dockerfile, Docker Compose, NGINX y GitHub Actions) y los despliega en una EC2 por SSH |
| `myfactory-ticket` | Lleva las tareas de `myfactory-code` a Jira: un ticket por tarea aprobada, que se mueve y se comenta según avanza |
| `myfactory-validation` | Prueba los módulos `api` (REST) y `service` (gRPC) arrancándolos en el sandbox, por separado y conectados |
| `myfactory-logs` | Guarda los logs de los módulos con el `trackingId` de cada petición |

## Desplegar un proyecto

1. Prepara una EC2 con Docker y el plugin compose. El usuario de SSH debe poder usar Docker (grupo `docker`). El security group abre el 22 a MyFactory y el 8080 a quien use la aplicación.
2. En Settings → Valores del proyecto: `DEPLOY_HOST`, `DEPLOY_SSH_KEY` (marcado como secreto) y `DEPLOY_HOST_KEY` (la salida de `ssh-keyscan <servidor>`). Opcionales: `DEPLOY_USER` (ubuntu), `DEPLOY_PORT` (22), `DEPLOY_PATH`, `DEPLOY_DOMAIN` (dominio público con HTTPS de Let's Encrypt; su DNS debe apuntar a la EC2 y el security group abrir 80 y 443) y `DEPLOY_BASIC_AUTH` (`usuario:contraseña`, como secreto: la pide el dominio). Con dominio, cierra el 8080: por ahí se entra sin contraseña.
3. En Ship: Generar y después Publish. La aplicación queda en `http://<servidor>:8080/`.

Vista previa de un frontend, sin servidor: en Ship, dentro de cada módulo frontend, «Compilar vista previa». `myfactory-validation` compila el commit actual de main en el sandbox (instala con la red de salida y hace `npm run build` sin red) y deja `dist/` en la carpeta `previews/` del volumen de workspaces. El NGINX de la fábrica la sirve, en solo lectura, en `http://<módulo>.<proyecto>.localhost:8080/`: en la raíz, como desplegado. Solo son los ficheros del frontend; no hay backend detrás.

Variables de entorno de los módulos: valores del proyecto con destino `deploy`. `NOMBRE` va a todos los módulos y `<módulo>.NOMBRE` solo a ese; pueden ser secretos. Desde el historial de despliegues se puede volver a cualquiera de las 5 últimas releases.

`myfactory-ship` descifra la clave SSH con `secrets/age.key`. En Linux, el contenedor (UID 10001) debe poder leerla: `sudo chown 10001 secrets/age.key`.

## Jira

En Settings → Valores del proyecto: `JIRA_URL` (`https://<empresa>.atlassian.net`), `JIRA_EMAIL`, `JIRA_API_TOKEN` (marcado como secreto; se crea en id.atlassian.com → Seguridad → API tokens) y `JIRA_PROJECT_KEY`. El botón «Probar conexión» de Settings comprueba las credenciales y el proyecto. Instalaciones existentes: ejecuta `scripts/setup.sh` (añade `TICKET_DB_PASSWORD`) y crea el rol con `docker compose exec postgres sh /docker-entrypoint-initdb.d/01-schemas.sh`.

Avisos por Telegram (Code → Ticket → Settings → Telegram): cuando una task del tablero se resuelve o se bloquea, se avisa en un grupo de Telegram con el issue y el motivo. Valores del proyecto: `TELEGRAM_BOT_TOKEN` (secreto; se crea con @BotFather → `/newbot`) y `TELEGRAM_CHAT_ID` (id del grupo, negativo: añade el bot al grupo, escribe un mensaje y míralo en `https://api.telegram.org/bot<token>/getUpdates`). El botón «Enviar mensaje de prueba» lo comprueba. Sin estos valores no se envía nada, y un aviso que falla solo queda en el log.

GitHub (Code → Ticket → Settings → GitHub): el valor del proyecto `GITHUB_TOKEN` (secreto) es el token con el que `myfactory-runner` sube los cambios de las tasks external y lanza las actions de despliegue. Fine-grained, con los repositorios del proyecto y `Contents` y `Actions` en «Read and write»; o clásico, con `repo` y `workflow`. «Probar conexión» dice de quién es y qué le falta. Sin él, el runner usa lo que tenga configurado su equipo.

### Tablero de tasks (Code → Ticket → Tasks)

Al revés que los tickets: pones la etiqueta `to-do` a un issue del proyecto de Jira y cada 10 minutos (o con «Leer Jira ahora») MyFactory lo apunta en «To do» y le quita la etiqueta. Desde ahí la task vive en MyFactory: en Jira no se comenta ni se mueve nada más. Las tasks se resuelven de una en una por proyecto (To do → Doing → Done, o Blocked con el motivo). «Resolve in» decide cómo:

- **internal**: un plan de `myfactory-code` sobre el módulo cuyo nombre sea una etiqueta del issue (o el único módulo con reglas aprobadas), que se aprueba solo.
- **external**: Claude Code en una carpeta de tu equipo (ruta absoluta: un repositorio git o una carpeta con varios dentro), con el runner del host. Claude Code trabaja en worktrees aparte, en la rama `jira/<CLAVE>` desde `origin/develop`: las carpetas originales no se tocan, estén en la rama que estén. Usa la suscripción de Claude Code (sin `ANTHROPIC_API_KEY`).

```sh
scripts/install-runner.sh --allow ~/maia-projects --deploy --github-https
```

Lo deja instalado como servicio de macOS: arranca con la sesión y toma las tasks solo (To do → Doing en unos segundos). El log está en `~/.myfactory-runner/runner.log`; `scripts/install-runner.sh --uninstall` lo quita. Para probarlo a mano: `cargo run --release -p myfactory-runner -- --allow ~/maia-projects`.

Qué hace al terminar una task depende de cómo se arranque:

- Sin más: un commit en la rama `jira/<CLAVE>` de cada repositorio cambiado (si se bloquea, un commit WIP). No sale nada del equipo.
- `--push`: si terminó bien, pone los commits al día con `origin/develop` y los sube a `develop`. Si alguno choca, no se sube ninguno y la task queda en Blocked. Antes de empezar comprueba que llega al remoto: si no (token caducado o sin permisos), la task pasa a Blocked sin que Claude Code trabaje.
- `--deploy` (incluye `--push`): además despliega en dev cada repositorio que tenga `.github/workflows/deploy-develop.yml`, con `gh`: lanza el workflow (o sigue el que sale solo con el push) y espera a que termine, 30 minutos como mucho. Si el despliegue falla, la task queda en Blocked aunque el código ya esté en `develop`.

Si Claude Code terminó bien y solo falló la subida o el despliegue, el trabajo no se pierde: el commit queda en la rama `jira/<CLAVE>` y el botón de la tarjeta pasa a «Reintentar subida». Al pulsarlo, el runner retoma esa rama y solo la sube y la despliega, sin volver a lanzar Claude Code. En el resto de bloqueos, «Reintentar» empieza de cero.

Para subir y desplegar usa el `GITHUB_TOKEN` del proyecto (Ticket → Settings → GitHub); si el proyecto no lo tiene, `--github-https` hace que los remotos `git@github.com:` vayan por HTTPS con la cuenta de `gh` del equipo (el servicio no ve el agente de SSH de tu terminal, y sin una de las dos cosas el push falla con «Permission denied (publickey)»). `--base` cambia `develop` por otra rama (y el workflow, por `deploy-<rama>.yml`). `--allow` limita las carpetas en las que puede trabajar (por defecto, `$HOME`). El resultado, con lo que se subió y se desplegó, sale en la task y en el aviso de Telegram. El botón «Logs» de cada tarjeta enseña en directo lo que va haciendo: lo que dice Claude Code, las órdenes que ejecuta, los archivos que toca, y el commit, el push y el despliegue. Si el runner deja de dar señales 15 minutos, la task pasa a Blocked; desde el tablero se vuelve a poner en To do.

## Verifier y logs

Página Verifier (debajo de Ship): «Verificar todo» o «Verificar» en un módulo. `myfactory-validation` copia main al sandbox, compila cada `api` y `service`, los arranca en una red interna propia de la validación (sin salida a internet) y una sonda les hace peticiones de verdad con casos que salen de sus reglas, sin IA: petición mínima, entrada no válida, clave que no existe, reglas comprobadas sobre la petición y el OpenAPI de cada `api`. Fases: `schema` (las tablas de cada servicio, según su IR y su vocabulario, contra el reparto aprobado de cada base de datos; los avisos no hacen fallar), cada módulo por separado, las `api` con `<SERVICIO>_GRPC_ADDR` de sus `service` y las `api` con sus `service` parados (deben dar un error limpio).

El código generado escribe logs en JSON con un `trackingId` por petición (cabecera y metadato gRPC `x-tracking-id`): la `api` lo crea si no llega, lo pasa a sus `service` y lo devuelve en la respuesta y en el cuerpo de error. `myfactory-logs` guarda los de la validación y, si se marca «Logs del despliegue» en el módulo, los de lo desplegado (los trae `myfactory-ship` por SSH cada `LOGS_POLL_SECS`, 30 s). En Verifier, «recorrido» enseña por qué módulos pasó un caso, cuánto tardó cada uno y dónde falló. Se guardan `LOGS_RETENTION_DAYS` días (7).

Instalaciones existentes: ejecuta `scripts/setup.sh` (añade `VALIDATION_DB_PASSWORD` y `LOGS_DB_PASSWORD`) y crea los roles con `docker compose exec postgres sh /docker-entrypoint-initdb.d/01-schemas.sh`. Los módulos generados antes de esta fase no escriben el `trackingId` hasta que se vuelvan a generar.

## Proyectos y módulos

El workspace de un proyecto es un solo repositorio git:

- `legacy/<importación>/`: cada zip importado o repositorio git traído (Analyze → Source). Un repositorio se guarda con su URL HTTPS, su rama y, si es privado, un token de acceso cifrado con la clave de conectores (no vuelve a salir); traerlo copia su rama sin historial ni `.git`, con los mismos filtros y límites que un zip. Nadie escribe ahí después de importar.
- `<módulo>/`: una carpeta por módulo. Si el módulo sale de un análisis, se migra o se importa:
  - Migrar: la carpeta empieza vacía; sus reglas se extraen de `legacy/`, se aprueban y el código se genera desde ellas.
  - Importar tal cual: la carpeta empieza con una copia de su código de `legacy/` y se queda con él. No tiene reglas ni se genera; solo se prepara su Docker para desplegarlo con Ship.
- Un módulo también se importa sin legacy (Code → Modules → «Importar módulo»): el zip es su código y va directo a `<módulo>/`, sin migrar. Se analiza su carpeta (el resumen queda en el módulo) y se prepara su Docker para Ship. No tiene reglas ni se genera.

Analyze tiene tres pestañas, con su progreso dibujado encima: Source (traer el código), Analyze (el análisis y su informe) y Code (los módulos que propone). Un módulo se crea desde Analyze → Code (el análisis lo propone y la persona pone el nombre) o a mano desde la pestaña Modules de Code. Plan, Code y Tracking trabajan sobre el módulo elegido en el selector. Los agentes leen todo el repositorio, pero solo escriben en la carpeta de su módulo.

| Pieza | Qué hace |
|---|---|
| `crates/myfactory-memory` | Proyectos, módulos (tabla `modules`, su carpeta y su plan), workspace git (worktrees, integración, rollback), valores y secretos cifrados, grafo en MyGraph |
| `crates/myfactory-tracking` | Registro de los pasos de todos los servicios y progreso en vivo |
| `crates/myfactory-analyzer` | Cola de análisis de una carpeta (una importación de `legacy/` o un módulo); propone un módulo por cada parte detectada, con su tipo y su plan: lenguajes, módulos y arquitectura, símbolos e imports (tree-sitter), endpoints, código duplicado, accesibilidad y dependencias; vulnerabilidades con Trivy, informe PDF con Typst y borrador de plan; envía el grafo a `myfactory-memory` |
| `crates/myfactory-code` | Cola de planes y tareas, por módulo: el planificador divide el plan del módulo en tareas que una persona aprueba; un programador por tarea en su worktree (herramientas confinadas, sin terminal ni red); el verificador ejecuta build y tests en el sandbox y revisa el diff; myfactory-memory integra en main |
| `crates/myfactory-llm` | Trait `LlmProvider` con tipos neutrales y los adaptadores de Claude (API HTTP de Messages y suscripción de Claude Code) y de modelos locales compatibles con OpenAI (`local`, el Student): precios, coste por llamada y elección del modelo por propósito |
| `crates/myfactory-ship` | Despliegue por SSH en una EC2 (releases, `docker compose up`, comprobación de los contenedores) y cola de generación de los ficheros de despliegue: Dockerfile por módulo según su tipo y su ecosistema (plantillas fijas; el LLM solo completa los datos que no se deducen), Docker Compose con una pasarela de NGINX y un workflow de GitHub Actions que construye las imágenes; no toca los ficheros que una persona editó |
| `crates/myfactory-ticket` | Tickets de Jira de las tareas: escucha Tracking, crea un ticket por tarea aprobada con su módulo como etiqueta, y lo mueve y comenta según avanza; cola con reintentos y en orden por proyecto. También el tablero de tasks: recoge los issues con la etiqueta `to-do` y los resuelve de uno en uno |
| `crates/myfactory-runner` | Runner del host: resuelve las tasks external del tablero con Claude Code en los repositorios locales; con `--deploy`, sube los cambios a `develop` y los despliega en dev |
| `crates/myfactory-validation` | Cola de validaciones: casos desde la IR de cada módulo (sin LLM), build en el sandbox, módulos en una red interna `mfv-*` y la sonda (`probe`, la misma imagen) con un cliente gRPC dinámico (`protox` + `prost-reflect`) y uno REST; fases por separado, conectados y con los `service` caídos; envía los logs de cada contenedor a `myfactory-logs` |
| `crates/myfactory-logs` | Logs de los módulos de los proyectos (validación y despliegue), parseados del JSON de `tracing`, con su `trackingId`; consulta, recorrido de un `trackingId` (`GetFlow`), en vivo y retención |
| `crates/myfactory-sandbox` | Cliente del sandbox compartido por `myfactory-code` y `myfactory-validation`: Docker a través del proxy, copia del worktree y órdenes por ecosistema |
| `crates/myfactory-sandbox-proxy` | Único servicio con el socket de Docker: solo deja crear contenedores de sandbox sin privilegios, sin red (salvo la instalación de dependencias con órdenes fijas, y las redes internas `mfv-*` de las validaciones, sin salida) y con límites |
| `crates/myfactory-distill` | Modelos propios ([docs/llm-plan.md](docs/llm-plan.md)): ejemplos que la fábrica ya validó (filtro de secretos, duplicados, benchmark apartado por operación), datasets congelados en `MODELS_DIR`, versiones del Student, activar y volver atrás, cola de trabajos (`train` y `serve` para el entrenador del host; `evaluate` y `teacher` para `myfactory-code`) y el bucle de aprendizaje continuo. Ver [Modelos propios](#modelos-propios-el-student) |
| `trainer/` | Entrenador del Student en el host, en Python con MLX (la única pieza fuera de Rust): QLoRA con `mlx_lm.lora`, salidas del benchmark y `mlx_lm.server` con la versión activa |
| `crates/myfactory-api` | API REST (axum) para el frontend, con OpenAPI en `/api/openapi.json` y progreso por SSE |
| `crates/myfactory-proto`, `crates/myfactory-rpc` | Contratos gRPC (`proto/`) y utilidades comunes de gRPC sobre UDS |
| `frontend` | Vite, React y Tailwind, con el estilo de la familia MyGraph |

## Arrancar con Docker

```sh
./scripts/setup.sh            # .env, claves age e imágenes del sandbox
# Pon la clave de Claude en CLAUDE_KEY del .env (sin ella, la extracción de reglas y Generar avisan)
docker compose up -d --build
```

La aplicación queda en <http://127.0.0.1:8080>. No hay autenticación: el puerto solo escucha en `127.0.0.1`.

Extracción de reglas (variables de `myfactory-analyzer`): `RULES_WORKERS` (módulos a la vez, 3 por defecto) y `RULES_PARALLEL_CHUNKS` (trozos de una misma fase que se preguntan a la vez al modelo, 2 por defecto; 1 = de uno en uno). Con la suscripción de Claude Code, cada llamada a la vez es una sesión de `claude`: el máximo a la vez es el producto de las dos.

Sandbox (`myfactory-code` y `myfactory-validation`): `SANDBOX_MEMORY_MB` es la memoria de cada contenedor de build y tests (6144 por defecto, el máximo que deja `myfactory-sandbox-proxy`). Los módulos Rust se compilan de uno en uno y sin información de depuración: un `service` generado grande no cabe de otra forma. Si un build se queda sin memoria (Docker lo para o rustc termina con SIGKILL), la tarea se bloquea con ese motivo en vez de volver al programador.

Antes de empezar una tarea, `myfactory-code` comprueba que en el disco de Docker queden `SANDBOX_MIN_DISK_GB` libres (10 por defecto) y en la máquina `SANDBOX_MEMORY_MB` de memoria. Si no, limpia: las copias del sandbox de tareas que ya no están en marcha, la caché de build y las imágenes colgantes de Docker (como mucho cada 10 minutos; qué se borra lo fija `myfactory-sandbox-proxy`, nunca imágenes etiquetadas ni volúmenes). Si no basta, las tareas esperan en la cola con «esperando recursos: …» y arrancan solas cuando hay sitio. Si el disco se llena a media tarea, la tarea vuelve a la cola en vez de gastar ciclos.

Además, cada `HYGIENE_MINUTES` (30 por defecto) `myfactory-code` borra las copias del sandbox de tareas que ya no están en marcha y, si el disco libre baja del doble de `SANDBOX_MIN_DISK_GB`, limpia también Docker, antes de que las tareas tengan que esperar. Los builds van de uno en uno o de varios a la vez según la memoria de la máquina de Docker: los que caben en ella menos 2 GB, a `SANDBOX_MEMORY_MB` cada uno (como poco uno; `SANDBOX_MAX_BUILDS` lo fija a mano). Las tareas siguen escribiendo código en paralelo; lo que espera es la compilación. Los contenedores del sandbox y de la validación se borran con sus volúmenes anónimos (los que declaran las imágenes de Postgres y Redis), que antes se quedaban huérfanos.

Salud de la fábrica: `GET /api/code/health` da el disco y la memoria libres, los builds en marcha, las tareas que esperan recursos y desde cuándo, las bloqueadas en las últimas 24 h por la máquina (sin memoria o con el sandbox caído), la última limpieza y el pico de memoria de los últimos builds por ecosistema (se lee cada 2 s mientras corren; se pierde al reiniciar `myfactory-code`), para ajustar `SANDBOX_MEMORY_MB` con datos. Mientras un plan genera, el panel del plan avisa con una franja si una tarea lleva más de 30 minutos esperando recursos, si alguna se bloqueó por la máquina o si queda menos de 1,5 veces el disco o la memoria que hacen falta o si el pico de los builds de algún ecosistema pasa del 90 % de `SANDBOX_MEMORY_MB`.

Datos reales del legacy: una copia `pg_dump -Fc` (o `-Ft`) con datos subida en Bases de datos se guarda fuera de git (`<workspaces>/data/<proyecto>/`) y la validación la usa en la fase `legacy`: la restaura en la base de datos de cada servicio, ejecuta su `migration/<módulo>.sql`, compara las filas y repite las peticiones que leen datos. Tamaño máximo de la copia: `DATABASE_DUMP_MAX_BYTES` (en `myfactory-api` y `myfactory-memory`, 5 GiB por defecto); tiempo máximo de la restauración: `VALIDATION_LEGACY_TIMEOUT_SECS` (`myfactory-validation`, 3600 s). Los datos no se anonimizan.

## Modelos propios (el Student)

Un modelo pequeño y local (el Student) aprende de Claude con las tareas que la fábrica ya validó, y programa las tareas sencillas. Plan completo en [docs/llm-plan.md](docs/llm-plan.md). Hay un solo Student para toda la fábrica: cada proyecto decide si sus tareas entrenan y si el Student programa las suyas.

**Primera vez** (instalaciones que ya existían antes de `myfactory-distill`):

```sh
./scripts/setup.sh                    # añade DISTILL_DB_PASSWORD al .env
docker compose up -d postgres
docker compose exec postgres sh /docker-entrypoint-initdb.d/01-schemas.sh   # rol y esquema distill
docker compose up -d --build
```

**El entrenador**, en el Mac (Apple Silicon), fuera de Docker: Docker en macOS no ve la GPU. Detalles en [trainer/README.md](trainer/README.md).

```sh
python3 -m venv .venv-trainer
.venv-trainer/bin/pip install -r trainer/requirements.txt
.venv-trainer/bin/python trainer/trainer.py --serve
```

Pide sus trabajos a `myfactory-api` cada 15 s, entrena con MLX y, con `--serve`, mantiene `mlx_lm.server` en `127.0.0.1:8090` con la versión activa. Los datasets y los adaptadores van en `models/` (`MODELS_DIR`), la misma carpeta que monta `myfactory-distill`.

**Pasos, en la página Models del proyecto:**

1. **«Sus tareas entrenan»** (`distill.collect`): cada tarea integrada que toca solo ficheros de `src/ops/` (y sus tests) se guarda como ejemplo, uno por operación. Nunca entra código de `legacy/` ni datos.
2. **«Guardar las tareas ya integradas»**: el mismo proceso para lo ya hecho (el resultado sale en Tracking, `distill.backfill`).
3. **«Congelar dataset»**: los ejemplos aprobados pasan a `models/datasets/dNNNN/` (entrenamiento, validación y benchmark; el benchmark se aparta por operación).
4. **«Probar sin entrenar»**: el modelo base contesta el benchmark y `myfactory-code` lo comprueba en el sandbox (build, tests y test por regla, sin IA). Es el punto de partida.
5. **«Entrenar»**: QLoRA sobre el modelo base; el adaptador queda en `models/adapters/mNNNN/`. Después se evalúa igual.
6. **«Activar»** la versión que mejora a la anterior en el benchmark. Volver atrás es activar otra: los adaptadores no se borran.
7. Para que el Student programe: `LOCAL_LLM_URL=http://host.docker.internal:8090` en el `.env`, `docker compose up -d myfactory-code` y **«El Student programa sus tareas bajas»** (`distill.use_student`). Solo toma tareas `code_low` de un único fichero de `src/ops/`; si el revisor lo rechaza dos veces, sube a Claude. La revisión del diff sigue en Claude.

Debajo de las tareas de cada plan, el panel «Teacher y Student» muestra qué parte hace cada uno y con qué modelo. El conocimiento del Student está en su adaptador LoRA: solo aprende cuando se entrena una versión nueva con un dataset nuevo.

Aprendizaje continuo (variables de `myfactory-distill`): `DISTILL_MIN_NEW_EXAMPLES` (aprobados nuevos para entrenar solo; 0 = nunca), `DISTILL_CHECK_MINUTES` (60) y `DISTILL_AUTO_PROMOTE` (`false`: activa una persona).

## Desarrollo

```sh
# Postgres y MyGraph para las pruebas
docker run -d --name mf-pg-test -e POSTGRES_PASSWORD=admin -e POSTGRES_DB=myfactory -p 127.0.0.1:55432:5432 postgres:17
docker run -d --name mf-graph-test -p 127.0.0.1:56660:6660 julioacontreras/mygraph:0.4.0

# Rust: las pruebas de integración se saltan sin estas variables
export TEST_DATABASE_URL=postgres://postgres:admin@127.0.0.1:55432/myfactory
export TEST_MYGRAPH_ADDR=127.0.0.1:56660
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
# Compilan y arrancan módulos generados (tarda): el generador y la sonda de la validación
TEST_CARGO_BUILD=1 cargo test -p myfactory-codegen-rust -p myfactory-validation

# Frontend (con la API en 127.0.0.1:8000)
cd frontend && npm install && npm run dev
npm run gen:api    # regenera los tipos a partir del OpenAPI de myfactory-api
npm test
```

## Branding

Logotipo en [branding/](branding/): `logo.png` (silueta y nombre) y `logo-mark.png` (solo la silueta), con el degradado azul → violeta. Los iconos de la app (favicon, apple-touch-icon y la marca de la cabecera) están en [frontend/public/](frontend/public/) y salen de `logo-mark.png`.
