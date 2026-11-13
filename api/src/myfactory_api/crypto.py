"""Cifrado de secretos con age (clave pública X25519).

myfactory-api solo tiene la clave pública: cifra el valor antes de enviarlo
a myfactory-memory, que lo guarda tal cual. Solo los servicios que usan el
secreto tienen la clave privada.
"""

import pyrage


class SecretsDisabled(Exception):
    """No hay clave pública configurada."""


def encrypt(plaintext: bytes, public_key: str | None) -> bytes:
    if not public_key:
        raise SecretsDisabled("no hay clave pública age configurada (AGE_PUBLIC_KEY)")
    recipient = pyrage.x25519.Recipient.from_str(public_key)
    return pyrage.encrypt(plaintext, [recipient])
