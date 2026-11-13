# MyFactory

Crear un conjunto de servicios y un frontend para crear una fábrica de software.

## Arquitectura

### Comunicación entre servicios
- Los servicios internos se comunican con gRPC sobre Unix Domain Sockets (UDS), con `tonic`.
- Los contratos `.proto` están en una carpeta compartida por todos los servicios.
- Como cada servicio corre en su propio contenedor, los sockets viven en un volumen de Docker compartido (`/run/myfactory/<servicio>.sock`). Cada servicio crea su socket y monta los de los servicios a los que llama. UDS obliga a que todos los contenedores estén en el mismo host.
- Única excepción: MyGraph habla TCP (ver `myfactory-memory`).

### Organización del código
- Todos los servicios están en Rust, `myfactory-api` incluido, y forman un único workspace de Cargo. Cada servicio es un binario, y el código común va en crates compartidos (por ejemplo, `myfactory-llm` y el código generado a partir de los `.proto`).
- Cada servicio tiene su propia imagen de Docker. Las imágenes de Rust salen de un Dockerfile multi-stage sobre el workspace, que compila solo el binario del servicio y lo copia a una imagen mínima.
- El código se escribe en inglés, con comentarios en español.

### Datos en Postgres
Cada servicio tiene su propio esquema en el mismo Postgres y es el único que lo lee y lo escribe. Los demás le piden los datos por gRPC.
- `myfactory-memory`: tablas Project y ProjectValue.
- `myfactory-tracking`: tabla Tracking.
- `myfactory-code` y `myfactory-analyzer`: su cola de trabajos.

### Tareas largas y progreso
Analizar un repositorio o generar código tarda minutos.
- Cada servicio que tiene tareas largas tiene su propia cola de trabajos, que funciona dentro de Docker, igual en local que en AWS. `myfactory-code` tiene la suya para generar código y `myfactory-analyzer` la suya para los análisis.
- Las colas gestionan los procesos. Cada servicio es el único que gestiona su cola. Los demás le piden por gRPC encolar un trabajo, consultar su estado o recibir su progreso, y nunca tocan la cola de otro servicio.
- Cada cola es una tabla de trabajos en el esquema de su servicio, leída con `SELECT ... FOR UPDATE SKIP LOCKED`. No añade otro contenedor ni depende de servicios propios de AWS como SQS, y los trabajos sobreviven a los reinicios.
- Cada servicio informa del estado de sus trabajos a `myfactory-tracking`.
- Progreso en el frontend: `myfactory-api` se suscribe por gRPC en streaming a `myfactory-tracking` y lo reenvía al frontend por SSE, para las páginas Tracking y Code. No se usa WebSocket porque el progreso solo va del servidor al navegador.

### Proveedor de IA
- El proveedor inicial es Claude, pero debe poder cambiarse sin tocar los servicios.
- Un crate compartido, `myfactory-llm`, define un trait `LlmProvider` con tipos propios y neutrales: mensajes, definición de herramientas, llamadas a herramientas, motivo de parada, uso de tokens y streaming. `myfactory-code` y `myfactory-analyzer` solo dependen de ese trait, y el bucle de agentes se escribe una vez sobre él.
- Hay un adaptador por proveedor. El primero es el de Claude, contra la API HTTP de Messages, porque no hay SDK oficial de Anthropic para Rust. El proveedor, el modelo y las credenciales se eligen por configuración, no en el código.
- Lo específico de cada proveedor (caché de prompts, razonamiento, manejo de rechazos) queda dentro de su adaptador. Cambiar de proveedor no exige cambiar código, pero sí volver a probar y ajustar los prompts.

### Elección del modelo según la situación
No todas las tareas necesitan el modelo más capaz, así que el modelo se elige en cada llamada.
- **Perfiles**: unos pocos perfiles con nombre, cada uno con su proveedor y su modelo. Por ejemplo, `fast` (Haiku), `standard` (Sonnet) y `deep` (Opus). Cada perfil puede usar un proveedor distinto.
- **Propósitos**: el código no pide un modelo, pide un propósito, y la configuración decide qué perfil le toca. Valores iniciales:

  | Propósito | Perfil |
  |---|---|
  | Resumir un fichero para el grafo | `fast` |
  | Mensaje de commit, comentario de Jira | `fast` |
  | Clasificar un ticket o un hallazgo | `fast` |
  | Programar una tarea de complejidad baja o media | `standard` |
  | Revisar un diff | `standard` |
  | Programar una tarea de complejidad alta | `deep` |
  | Planificar: dividir el plan en tareas | `deep` |
  | Decidir si un monolito se divide | `deep` |

- **Complejidad por tarea**: el planificador marca cada tarea como baja, media o alta, y el programador usa el perfil que corresponde.
- **Subida de perfil**: si el verificador rechaza dos veces una tarea, el siguiente intento usa el perfil superior. El cambio queda registrado en Tracking.
- **Medición**: Tracking guarda el perfil, el modelo, los tokens y el coste de cada llamada, y si la tarea pasó la verificación. Con eso se ajustan los perfiles.
- Lo que resuelve una herramienta (tree-sitter, Semgrep, Trivy) no pasa por el LLM.

### Ajustes de IA por proyecto
- Los **valores por defecto** (perfiles, propósitos y límites) están en la configuración de los servicios. Un proyecto nuevo funciona sin configurar nada.
- La tabla Project tiene un campo `llm_settings` (JSONB) que guarda **solo lo que el proyecto cambia**: perfiles, propósitos, presupuesto del proyecto, coste máximo por tarea, número de reintentos y si se permite la subida de perfil. Al leerlo se combina con los valores por defecto, así un proyecto recibe las mejoras de los valores por defecto que no ha cambiado.
- Las **credenciales no van en `llm_settings`**: solo el nombre del proveedor. La API key de cada proveedor es un secreto global de Docker, montado solo en `myfactory-code` y `myfactory-analyzer`. Un proyecto puede usar la suya guardándola como secreto en ProjectValue; si existe, tiene prioridad sobre la global.
- Al guardar, `myfactory-memory` comprueba que cada proveedor y modelo existe en la configuración de proveedores.
- `myfactory-code` y `myfactory-analyzer` piden los ajustes a `myfactory-memory` por gRPC. **Al empezar un trabajo guardan una copia** de los ajustes y la registran en Tracking. Si alguien los cambia a mitad de una generación, las tareas en marcha no cambian de modelo, y siempre se sabe con qué modelo se hizo cada paso.
- Se editan desde la página Settings del frontend.

### Seguridad
- **Autenticación**: por ahora no hay autenticación. Como cualquiera que llegue a `myfactory-api` puede generar código, gastar presupuesto de IA y gestionar secretos, el frontend y `myfactory-api` no se exponen a internet: en local escuchan solo en `127.0.0.1`, y en AWS solo son accesibles por una red privada (VPN o lista de IPs permitidas). La autenticación se añadirá en `myfactory-api` cuando haga falta, sin tocar los servicios internos.
- **Zips importados**: `myfactory-memory` los valida antes de crear el repositorio: zip-slip, tamaño máximo y número de ficheros.
- **Código generado**: sus builds y tests se ejecutan en un contenedor aislado que solo monta su worktree.
  - `myfactory-code` también corre en un contenedor, y montarle `/var/run/docker.sock` le daría control total del host. Por eso no habla con Docker directamente, sino con un **proxy del socket de Docker que valida cada petición**: `myfactory-sandbox-proxy`, un binario pequeño del workspace de Cargo que corre en su propio contenedor y es el único que monta `/var/run/docker.sock`.
  - El proxy solo permite crear, arrancar, esperar, leer los logs y borrar contenedores. Rechaza la creación si no cumple todo esto: una imagen de la lista permitida, un único montaje dentro de la carpeta de worktrees, sin `privileged`, sin capacidades añadidas, sin red del host ni acceso a internet, usuario no root y límites de CPU, memoria, procesos y tiempo.
  - Proxies genéricos como `docker-socket-proxy` de Tecnativa no bastan, porque filtran por tipo de operación, no por sus parámetros: si permiten crear contenedores, permiten crear uno privilegiado que monte el host.
- **Secretos**: los guarda `myfactory-memory` en la tabla ProjectValue de su esquema, con los campos nombre, valor, destino y environment. El environment indica la herramienta y el lugar donde se almacena el secreto, por ejemplo GitHub → Environments → Secrets.
  - El valor se guarda cifrado, nunca en claro, con cifrado de clave pública (X25519, formato `age`). `myfactory-api` cifra con la clave pública: puede cifrar, pero no descifrar. La clave privada no vive en Postgres: en local es un fichero montado como secreto de Docker; en AWS, Secrets Manager o KMS.
  - El valor nunca vuelve al frontend. La API solo permite crearlo, sustituirlo o borrarlo, y muestra el nombre, el destino y la fecha de cambio.
  - `myfactory-memory` guarda y entrega el valor cifrado, pero no tiene la clave privada y nunca lo descifra. Solo el servicio que lo usa tiene la clave privada y lo descifra (`myfactory-ship` para desplegar, `myfactory-ticket` para Jira, `myfactory-code` y `myfactory-analyzer` para las credenciales de IA). El valor nunca aparece en logs, en el Tracking ni en los prompts de la IA.
  - Cada lectura y cada cambio quedan registrados en `myfactory-tracking` (quién, qué secreto y cuándo, nunca el valor).
  - Al publicarlo en su destino se usa el mecanismo de la herramienta. GitHub, por ejemplo, exige cifrar el valor con la clave pública del repositorio antes de enviarlo por su API.

### Docker y volúmenes
- Cada servicio corre en su propio contenedor, y un único Docker Compose junta todo: `myfactory-api`, `myfactory-memory`, `myfactory-tracking`, `myfactory-analyzer`, `myfactory-code`, `myfactory-ticket`, `myfactory-ship`, `myfactory-sandbox-proxy`, el frontend, Postgres y MyGraph. El mismo Compose sirve en local y en AWS.
- Cada contenedor monta solo los volúmenes que necesita: el de sockets, el de workspaces (con los permisos de abajo) y, como secretos de Docker, la clave pública si cifra secretos (`myfactory-api`) o la clave privada si los descifra.
- Solo se publican hacia fuera el frontend y `myfactory-api`, y solo en `127.0.0.1` o en una red privada mientras no haya autenticación (ver Seguridad). Postgres y MyGraph quedan en la red interna.
- Los arranques van en orden con `depends_on` y `healthcheck`: primero Postgres y MyGraph, después `myfactory-tracking` y `myfactory-memory`, y al final el resto.
- Este Compose es el de MyFactory. No confundirlo con el que `myfactory-ship` genera para los proyectos.
- Un volumen de Docker compartido guarda los workspaces, con una carpeta por proyecto (`/workspaces/<project_id>`), que es un repositorio git. Los servicios acceden al sistema de ficheros directamente, porque herramientas como tree-sitter, Semgrep, Trivy o los builds necesitan rutas reales.
- En AWS es un volumen EBS de la misma máquina, coherente con UDS. Si algún día hay varias máquinas, EFS. S3 no sirve, porque git necesita un sistema de ficheros POSIX.
- Solo `myfactory-memory` monta los repositorios (`.git`) con escritura. Los demás servicios montan solo la carpeta de worktrees, así nadie puede saltarse el control, y los que solo leen la montan en solo lectura.
- Todos los contenedores usan el mismo UID, para evitar problemas con el propietario de los ficheros.
- MyGraph es un contenedor más, con su propio volumen de datos. Su puerto queda dentro de la red interna de Docker y no se publica.

## Módulos

### Módulo: myfactory-api
Servicio API REST que hace de puente entre el frontend y los servicios de myfactory.
#### Requisitos
- Lenguaje Rust, con `axum` (HTTP) y `utoipa` (OpenAPI). Al principio se planteó en Python; se pasó a Rust para compartir los crates de gRPC con el resto de servicios y tener una sola cadena de herramientas.
- Escribir el código en inglés con comentarios en español
- API REST para comunicarse con el frontend. Publica su OpenAPI en `/api/openapi.json`, y el frontend genera sus tipos a partir de él
- Cifra los secretos con la clave pública `age` antes de enviarlos a `myfactory-memory`
- gRPC sobre UDS para comunicarse con los servicios internos
- Al importar un zip, lo entrega a `myfactory-memory`, que lo valida, crea el repositorio y hace el primer commit
- Se suscribe a `myfactory-tracking` y envía el progreso al frontend por SSE

### Módulo: myfactory-memory
Servicio que gestiona el workspace y las bases de datos de los proyectos. No gestiona procesos: no tiene cola ni avisa al frontend.
#### Requisitos
- Servicio con gRPC sobre UDS y lenguaje Rust
- Escribir el código en inglés con comentarios en español
- Base de datos Postgres, en su propio esquema:
  * Project (nombre, resultado del analyzer y plan, path del workspace, base de datos de grafos, `llm_settings`)
  * ProjectValue (proyecto, nombre, valor, si es secreto, destino, environment y fecha de cambio): los valores de cada proyecto. Si es secreto, el valor se guarda cifrado y no se devuelve al frontend (ver Seguridad).
- Workspace: guarda los ficheros del código
- Base de datos de grafos: conecta los análisis y el código para que la IA pueda acceder más rápido a la información

#### Workspace
- Varios servicios leen y escriben los ficheros del mismo proyecto. `myfactory-api` escribe al importar un zip y lee para mostrar los archivos. `myfactory-analyzer` lee. `myfactory-code` escribe el código. `myfactory-ship` escribe Dockerfile, Compose y workflows. `myfactory-memory` lee para indexar el grafo.
- `myfactory-memory` controla el workspace. Es el único servicio que ejecuta git, crea y borra worktrees e integra cambios en la rama principal.
- Todas las peticiones sobre el workspace pasan primero por `myfactory-memory`, también las de lectura. Ningún servicio toca ficheros sin haber pedido antes su worktree.
- Los demás servicios le piden por gRPC un worktree (de lectura sobre un commit, o de escritura sobre una rama nueva), reciben su ruta, trabajan sobre esos ficheros y al terminar lo devuelven. `myfactory-memory` lleva el registro de qué worktree tiene cada servicio, con caducidad, y borra los abandonados.
- **Lecturas**: siempre sobre un commit concreto, no sobre la carpeta viva. Quien lee pide un worktree de solo lectura del commit actual, así un análisis no ve ficheros a medio escribir. Para leer unos pocos ficheros (por ejemplo, el visor de archivos del frontend), `myfactory-memory` los devuelve directamente por gRPC, sin crear un worktree.
- **Escrituras**: cada servicio que escribe trabaja en su propio `git worktree` y su propia rama, sin pisar a los demás. Al terminar, pide a `myfactory-memory` que integre la rama en la principal. Así `myfactory-code` y `myfactory-ship` pueden trabajar a la vez en el mismo proyecto.
- **Integración en la rama principal**: solo la hace `myfactory-memory`, con un bloqueo por proyecto en Postgres (`pg_advisory_lock`), porque git no admite dos operaciones a la vez sobre el mismo repositorio. Si hay conflicto, la integración se rechaza y el servicio que escribió vuelve a aplicar sus cambios sobre el commit nuevo.
- **Después de cada integración**: `myfactory-memory` registra el paso en `myfactory-tracking`, vuelve a indexar en MyGraph los ficheros cambiados (sacados del diff del commit) y devuelve el resultado (el commit nuevo, o el conflicto) al servicio que pidió la integración. Ese servicio es quien informa del progreso de su trabajo desde su propia cola.

#### Rollback
- Cada workspace es un repositorio git y cada paso es un commit. Un rollback es un `git reset` más su registro en `myfactory-tracking`.
- El grafo de MyGraph describe el código, así que después de un rollback hay que volver a sincronizarlo con el commit restaurado. Cada nodo guarda el commit en que se generó, y se reindexan los ficheros cambiados: `DETACH DELETE` de los nodos de los ficheros borrados y `MERGE` de los cambiados.

#### Base de datos de grafos: MyGraph
- Se usa MyGraph, un grafo de propiedades escrito en Rust y consultado con Cypher.
- Soporta varias bases de datos aisladas, así que cada proyecto tiene la suya (`CREATE DATABASE`), que es la que guarda la tabla Project.
- Se usa como servidor, con la imagen publicada en Docker (`julioacontreras/mygraph`), en un contenedor más del Docker Compose con su volumen de datos. Solo `myfactory-memory` se conecta a él.
- El servidor habla TCP (puerto 6660, protocolo v1), no UDS. Es la única excepción a la regla de UDS, y el puerto no se publica fuera de la red interna de Docker. Permite además conectar MyGraph Studio para inspeccionar el grafo.
- **Versión**: MyGraph 0.4.0. La imagen de Docker se fija en `julioacontreras/mygraph:0.4.0` (no `latest`) y el crate `mygraph-client` en el tag `v0.4.0` del repositorio.
- **Cliente Rust**: `myfactory-memory` usa el crate `mygraph-client`. Aunque el CHANGELOG de MyGraph dice que está publicado, no está en crates.io, así que se usa como dependencia git: `mygraph-client = { git = "https://github.com/julioacontreras/my-graph", tag = "v0.4.0" }`. Ofrece conexión con timeouts, consultas con parámetros (`params!`), transacciones que hacen rollback al soltarse, `ping` y utilidades de bases de datos y esquemas. Separa los errores de consulta, que mantienen la conexión, de los de conexión y protocolo.
  - El cliente es bloqueante (`std::net`, sin Tokio) y cada conexión atiende una petición a la vez. `myfactory-memory` corre sobre Tokio (`tonic`), así que las llamadas a MyGraph van en `spawn_blocking` o en un hilo dedicado, con un pool pequeño de conexiones.
  - Cada conexión tiene su propia sesión (`USE DATABASE`), así que cada conexión del pool selecciona la base de datos del proyecto antes de cada operación.
- **Modelo del grafo**:
  - Escritura idempotente con `MERGE` (`ON CREATE SET` / `ON MATCH SET`), y `UNWIND $rows ... MERGE` para indexar por lotes sin duplicar.
  - Restricciones `UNIQUE` sobre las claves de los nodos (por ejemplo, `File.path` y `Symbol.id`), creadas junto con la base de datos del proyecto con `CREATE CONSTRAINT IF NOT EXISTS`. Una violación deshace la sentencia y devuelve `ConstraintViolation` (`QueryError::is_constraint_violation()`).
  - Los índices de propiedades se crean a mano: uno por cada propiedad que se use para buscar nodos.
  - Al arrancar, `CALL db.labels()`, `db.indexes()` y `db.constraints()` comprueban que el esquema de cada proyecto está al día.
- **Actualizaciones de MyGraph**: 0.4.0 lee los datos de versiones anteriores, pero escribe un formato que 0.3 no lee. Antes de cada actualización se hace una copia del volumen de datos. Como el grafo se puede regenerar desde git, la copia es una comodidad: si falla, se reindexa.
- **Limitaciones (v0.4)**:
  - No hay escritores concurrentes. Las lecturas van en paralelo, pero las escrituras, el DDL y las transacciones explícitas bloquean el grafo entero, así que la reindexación va en lotes cortos.
  - No hay autenticación (`AUTH` se acepta pero no se comprueba) ni TLS, por eso el puerto no se expone.
  - Los índices son solo de igualdad, sin rango ni compuestos, y las restricciones son de una sola propiedad.
  - No hay import/export.
  - No hay búsqueda de texto ni vectorial. `=~` filtra por expresión regular, pero recorre los nodos. La búsqueda semántica para la IA necesita otra pieza, por ejemplo `pgvector` en Postgres.

### Módulo: myfactory-tracking
Servicio que registra todo lo que pasa en cada proyecto. Todos los servicios internos lo llaman por debajo para registrar sus pasos y resultados.
#### Requisitos
- Servicio con gRPC sobre UDS y lenguaje Rust
- Escribir el código en inglés con comentarios en español
- Tracking: guarda los pasos ejecutados y sus resultados (servicio, proyecto, trabajo, commit si lo hay, estado y fecha)
- Guarda la tabla Tracking en su propio esquema de Postgres y es el único que la escribe y la lee. No pasa por `myfactory-memory`, así que registrar un paso no depende de que `myfactory-memory` esté disponible.
- Lo llaman `myfactory-memory`, `myfactory-analyzer`, `myfactory-code`, `myfactory-ticket` y `myfactory-ship`
- `myfactory-api` lo consulta para la página Tracking del frontend y se suscribe en streaming para recibir el progreso

### Módulo: myfactory-analyzer
Crear un servicio para analizar
- la arquitectura
  - servicios internos
    - si es monolito
    - si se puede dividir en diferentes servicios
    - lenguajes utilizados
  - gateway intermediario
    - los endpoints
    - lenguajes utilizados
  - frontend
    - si se puede dividir en diferentes frontends
    - lenguajes utilizados
    - migración a React + Tailwind CSS
    - accesibilidad
- vulnerabilidades
- código duplicado
- generar el plan en markdown y el reporte de auditoría en PDF
- generar la lógica en dominios genéricos como SBVR + DMN (fuera de la primera versión)
#### Requisitos
- Servicio con gRPC sobre UDS y lenguaje Rust
- Escribir el código en inglés con comentarios en español
- Tiene su propia cola de trabajos para los análisis
#### Alcance
- Con herramientas existentes: detección de lenguajes, endpoints, código duplicado y vulnerabilidades (tree-sitter, Semgrep, Trivy u OSV), más el PDF.
- Con el LLM y revisión humana: decidir si un monolito se puede dividir.
- SBVR + DMN queda fuera de la primera versión.

### Módulo: myfactory-code
Servicio para crear código en el workspace utilizando `myfactory-memory` a partir de un plan.
#### Requisitos
- Servicio con gRPC sobre UDS y lenguaje Rust
- Escribir el código en inglés con comentarios en español
- Leer el plan y, con los agentes, generar el código y trackear todos los pasos, pudiendo hacer rollbacks
- Tiene su propia cola de trabajos para generar código
- Ejecuta los builds y tests del código generado en un contenedor aislado que solo monta su worktree, a través de `myfactory-sandbox-proxy` (ver Seguridad)

#### Orquestación de agentes
**Una tarea del plan = un trabajo en la cola = un worktree con su rama = un commit integrado = un registro en Tracking.** Así cada tarea se puede ejecutar en paralelo, seguir y deshacer por separado.

Tres roles:
1. **Planificador**: se ejecuta una vez por plan. Lee el `plan.md`, el resultado del analyzer y el grafo, y devuelve las tareas en formato estructurado (JSON): descripción, ficheros que toca, criterios de aceptación, complejidad y dependencias. Una persona aprueba la lista antes de empezar (botón "Generar" de la página Plan).
2. **Programador**: uno por tarea, en su propio worktree. Sus herramientas son leer ficheros, buscar en el grafo (a través de `myfactory-memory`), listar, escribir y editar dentro de su worktree, y lanzar el build y los tests en el contenedor aislado. No ejecuta comandos libres, no usa git y no tiene red. Las herramientas son llamadas gRPC que implementa `myfactory-code`, así el agente no puede salir de su worktree.
3. **Verificador**: primero comprobaciones fijas (build, tests, lint, Semgrep) y después una revisión con LLM del diff contra los criterios de aceptación. Si falla, devuelve la tarea al programador con el motivo. Si pasa, pide a `myfactory-memory` que la integre.

Paralelismo:
- Se ejecutan a la vez las tareas sin dependencias entre sí y que no tocan los mismos ficheros. Para empezar, 2 o 3 a la vez.
- Si la integración da conflicto, la tarea vuelve a la cola para aplicarse sobre el commit nuevo.

Límites (configurables por proyecto en `llm_settings`):

| Límite | Valor inicial |
|---|---|
| Turnos de herramientas por intento del programador | ~30 |
| Ciclos programador → verificador por tarea | 3 |
| Coste por tarea | presupuesto fijo |
| Presupuesto total del proyecto | con aviso al 80 % |
| Tiempo por tarea | ~20 min |

Si una tarea agota un límite, queda **bloqueada para revisión humana** en lugar de seguir gastando.

Fuera de la primera versión: agentes que crean otros agentes y agentes que hablan entre sí libremente. Toda la coordinación pasa por la cola y por Tracking. En `myfactory-analyzer`, las partes con LLM las hace un único agente de solo lectura.

### Módulo: myfactory-ticket
Gestión de los tickets para que los agentes trabajen con el módulo myfactory-code
#### Requerimientos
- Servicio con gRPC sobre UDS y lenguaje Rust
- Escribir el código en inglés con comentarios en español
- Modificar tickets en Jira, añadir comentarios, mover la tarjeta en el kanban

### Módulo: myfactory-ship
Gestión de la creación de la infraestructura con AWS, Docker, NGINX, GitHub Actions
#### Requerimientos
- Servicio con gRPC sobre UDS y lenguaje Rust
- Escribir el código en inglés con comentarios en español
- Crear la infraestructura con Docker Compose para poder probar tanto en local como desplegado
- Crear scripts para hacer el deploy automático

### Frontend
Aplicación para crear software

Páginas:
- Analyze: Página para analizar un código ya existente. Importar desde un zip. Al final tiene que generar un reporte en PDF y crear un nuevo plan.
- Plan: Poder ver el plan actual hecho en markdown y tener un botón "Generar"
- Code: Ver el grafo de conocimiento y el workspace que tiene todos los archivos.
- Ship: Tener el botón "Publish"
- Tracking: Poder ver toda la evolución de la aplicación y lo que falta.
- Settings: ajustes del proyecto.
  - IA: perfil de cada propósito (con proveedor y modelo), límites de coste y reintentos, y si se permite la subida de perfil. Junto a cada ajuste se muestra el consumo real que guarda Tracking. Lo que no se cambia muestra el valor por defecto.
  - Valores del proyecto (tabla ProjectValue): crear, sustituir y borrar. Los que no son secretos se ven completos. De los secretos solo se muestran el nombre, el destino, el environment y la fecha de cambio, nunca el valor.

#### Requerimientos
- usar Vite + React + Tailwind CSS
- comunicarse con `myfactory-api`
- recibir el progreso por SSE

## Decisiones pendientes

Ninguna por ahora.

## Orden de implementación

1. `myfactory-memory` + `myfactory-tracking` + `myfactory-api` + frontend mínimo, con el protocolo gRPC sobre UDS ya definido. `myfactory-tracking` va en la primera fase porque todos los demás servicios lo llaman.
2. `myfactory-analyzer` solo con análisis estático y el reporte.
3. `myfactory-code` con agentes, tracking y rollback sobre git.
4. `myfactory-ticket` y `myfactory-ship` al final, porque dependen de que lo anterior funcione.
