//! El plan de un módulo: el texto en markdown que escribe la persona y del
//! que salen sus reglas (o que las ajusta, en un módulo migrado).
//!
//! Las plantillas llevan sus instrucciones en comentarios HTML (`<!-- -->`),
//! que no son parte del plan: no se mandan al agente.

/// Lo que llevan por defecto los planes de las api y los servicios internos
/// (la plantilla del frontend). No cuenta como texto escrito por la persona.
pub const LOGS_LINE: &str =
    "Añadir el servicio de logs de myfactory-logs para poder hacer el monitoreo de este servicio";

/// El plan sin sus comentarios HTML.
pub fn without_comments(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut rest = md;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            // Un comentario sin cerrar llega hasta el final.
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    // Sin las líneas que solo tenían un comentario.
    let mut lines: Vec<&str> = Vec::new();
    for l in out.lines() {
        if l.trim().is_empty() && lines.last().is_some_and(|p| p.trim().is_empty()) {
            continue;
        }
        lines.push(l);
    }
    lines.join("\n").trim().to_owned()
}

/// El plan no dice nada: quitando comentarios, títulos, viñetas vacías, la
/// línea de logs por defecto y espacios, no queda texto. Una plantilla sin
/// rellenar está en blanco.
pub fn is_blank(md: &str) -> bool {
    without_comments(md).lines().all(|l| {
        let t = l.trim();
        t.is_empty()
            || t.starts_with('#')
            || t.trim_start_matches(['-', '*', '+']).trim_start() == LOGS_LINE
            || matches!(t, "-" | "*" | "+" | "- [ ]" | "1." | "|")
            || t.chars().all(|c| matches!(c, '-' | '|' | ':' | ' '))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_plans() {
        assert!(is_blank(""));
        assert!(is_blank("   \n"));
        let template = "# Plan de pagos\n<!-- Para qué sirve. -->\n\n## Objetivo\n<!-- ... -->\n\n## Operaciones\n<!-- una por línea -->\n- \n-\n";
        assert!(is_blank(template));
        assert!(!is_blank(&format!(
            "{template}\nCobra pedidos con tarjeta."
        )));
        assert!(!is_blank("## Operaciones\n- Cobrar un pedido"));
        // La línea de logs que trae la plantilla no es texto de la persona.
        assert!(is_blank(&format!(
            "{template}\n## Dependencias\n- {LOGS_LINE}\n-\n"
        )));
        // Un comentario sin cerrar no deja texto.
        assert!(is_blank("# X\n<!-- sin cerrar\nnada"));
    }

    #[test]
    fn comments_are_removed() {
        let md =
            "# Plan\n<!-- instrucción -->\n\n## Objetivo\nCobrar. <!-- en línea --> Y devolver.\n";
        assert_eq!(
            without_comments(md),
            "# Plan\n\n## Objetivo\nCobrar.  Y devolver."
        );
    }
}
