//! myfactory-sandbox-proxy: único servicio que monta `/var/run/docker.sock`.
//!
//! Escucha en su propio socket con la misma API HTTP de Docker y solo deja
//! pasar lo que permite [`policy`]: crear, arrancar, esperar, leer los logs y
//! borrar contenedores de sandbox que cumplen las reglas. myfactory-code habla
//! con él en lugar de con Docker, así nunca tiene control del host.

pub mod policy;
pub mod server;
