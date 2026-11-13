"""Genera el código Python de los contratos de proto/ en src/myfactory/.

Se ejecuta en desarrollo (`uv run python scripts/gen_proto.py`) y al construir
la imagen de Docker. El resultado no se guarda en git.
"""

import pathlib
import sys

from grpc_tools import protoc

API = pathlib.Path(__file__).resolve().parent.parent
PROTO = API.parent / "proto"
OUT = API / "src"


def main() -> None:
    protos = sorted(str(p.relative_to(PROTO)) for p in PROTO.rglob("*.proto"))
    well_known = pathlib.Path(protoc.__file__).parent / "_proto"
    args = [
        "protoc",
        f"-I{PROTO}",
        f"-I{well_known}",
        f"--python_out={OUT}",
        f"--pyi_out={OUT}",
        f"--grpc_python_out={OUT}",
        *protos,
    ]
    if protoc.main(args) != 0:
        sys.exit("falló la generación de los contratos")
    # Paquetes normales para que el empaquetado los encuentre.
    for d in (OUT / "myfactory").rglob("*"):
        if d.is_dir():
            (d / "__init__.py").touch()
    (OUT / "myfactory" / "__init__.py").touch()
    print(f"generados {len(protos)} contratos en {OUT / 'myfactory'}")


if __name__ == "__main__":
    main()
