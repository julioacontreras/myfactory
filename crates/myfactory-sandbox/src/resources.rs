//! Disco y memoria de la máquina de Docker, para no empezar un build que no
//! cabe.
//!
//! - El disco se mide sobre la carpeta del sandbox: el volumen de workspaces
//!   vive en el disco de Docker, que es el que se llena (caché de build,
//!   imágenes y las copias de cada tarea).
//! - La memoria es `MemAvailable` de `/proc/meminfo`: dentro de un contenedor
//!   es la de la máquina (la VM de Docker), con los contenedores vivos ya
//!   descontados.

use std::path::Path;

const GB: u64 = 1024 * 1024 * 1024;

/// Lo que hace falta libre para empezar una tarea.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Needs {
    pub disk_bytes: u64,
    pub mem_bytes: u64,
}

impl Needs {
    /// `SANDBOX_MIN_DISK_GB` (10 por defecto) de disco y la memoria de un
    /// contenedor del sandbox (`SANDBOX_MEMORY_MB`).
    pub fn from_env() -> Self {
        let gb: u64 = std::env::var("SANDBOX_MIN_DISK_GB")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(10);
        Self {
            disk_bytes: gb * GB,
            mem_bytes: crate::memory_bytes_from_env().max(0) as u64,
        }
    }
}

/// Lo que hay libre ahora. `None` si no se pudo medir (no se frena nada por
/// no saberlo).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Free {
    pub disk_bytes: Option<u64>,
    pub mem_bytes: Option<u64>,
}

/// Mide el disco de `path` y la memoria de la máquina.
pub fn measure(path: &Path) -> Free {
    Free {
        disk_bytes: disk_free(path),
        mem_bytes: mem_available(),
    }
}

/// Bytes libres para un usuario sin privilegios en el disco de `path`.
pub fn disk_free(path: &Path) -> Option<u64> {
    let st = rustix::fs::statvfs(path).ok()?;
    Some(st.f_bavail.saturating_mul(st.f_frsize))
}

/// `MemAvailable` de `/proc/meminfo`, en bytes (fuera de Linux, `None`).
pub fn mem_available() -> Option<u64> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

fn parse_meminfo(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Qué falta, para el motivo de una tarea que espera: `None` si cabe.
pub fn shortfall(needs: Needs, free: Free) -> Option<String> {
    let mut out = Vec::new();
    if let Some(d) = free.disk_bytes
        && d < needs.disk_bytes
    {
        out.push(format!(
            "{} de disco libres de {} (SANDBOX_MIN_DISK_GB)",
            gb(d),
            gb(needs.disk_bytes)
        ));
    }
    if let Some(m) = free.mem_bytes
        && m < needs.mem_bytes
    {
        out.push(format!(
            "{} de memoria libres de {} (SANDBOX_MEMORY_MB)",
            gb(m),
            gb(needs.mem_bytes)
        ));
    }
    (!out.is_empty()).then(|| format!("esperando recursos: {}", out.join(" y ")))
}

/// `3,1 GB`.
pub fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GB as f64).replace('.', ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEEDS: Needs = Needs {
        disk_bytes: 10 * GB,
        mem_bytes: 4 * GB,
    };

    #[test]
    fn says_what_is_missing() {
        let free = |d, m| Free {
            disk_bytes: Some(d),
            mem_bytes: Some(m),
        };
        assert_eq!(shortfall(NEEDS, free(20 * GB, 5 * GB)), None);
        assert_eq!(
            shortfall(NEEDS, free(26 * 1024 * 1024, 5 * GB)).as_deref(),
            Some("esperando recursos: 0,0 GB de disco libres de 10,0 GB (SANDBOX_MIN_DISK_GB)")
        );
        assert_eq!(
            shortfall(NEEDS, free(3 * GB + GB / 10, 2 * GB)).as_deref(),
            Some(
                "esperando recursos: 3,1 GB de disco libres de 10,0 GB (SANDBOX_MIN_DISK_GB) y \
                 2,0 GB de memoria libres de 4,0 GB (SANDBOX_MEMORY_MB)"
            )
        );
        // Lo que no se pudo medir no frena.
        assert_eq!(shortfall(NEEDS, Free::default()), None);
    }

    #[test]
    fn reads_mem_available() {
        let text = "MemTotal:        8025180 kB\nMemFree:          212340 kB\nMemAvailable:    5242880 kB\n";
        assert_eq!(parse_meminfo(text), Some(5 * GB));
        assert_eq!(parse_meminfo("MemTotal: 1 kB"), None);
    }

    #[test]
    fn measures_a_real_folder() {
        let d = tempfile::tempdir().unwrap();
        assert!(disk_free(d.path()).unwrap() > 0);
    }
}
