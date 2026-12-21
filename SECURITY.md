# Política de seguridad — Luanti (motor en Rust)

Este repositorio es un fork de [Luanti](https://github.com/luanti-org/luanti)
que reescribe el motor en Rust. El código C++ original de upstream no forma
parte del árbol (vive en el historial y en el repositorio original).

## Versiones soportadas

Solo se da soporte de seguridad a la última versión de `master` y a la
release pública más reciente del fork.

## Alcance

Nos preocupan especialmente:

* **Sandbox de mods (Luau y WASM)**: que un mod o juego pueda acceder al
  sistema anfitrión de forma no prevista (ejecución arbitraria de código,
  acceso a ficheros, red o GPU fuera de la API de `lmods`), o saltarse la
  validación de capacidades de `lmods` y la segunda barrera de los hosts
  (`lserver`/`landroid`).
* **Capacidades peligrosas**: `engine_hooks`, `raw_shaders`, `texture_packs`
  y `models` requieren consentimiento explícito
  (`[mods] dangerous_capabilities = true`). Sin él, un mod que las declare
  debe ser rechazado al cargar; un fallo que permita cargarlo o ejecutarlas
  sin consentimiento es un problema de seguridad.
* **Multijugador**: que un cliente, el servidor u otro cliente comprometa
  confidencialidad, integridad o disponibilidad (p. ej. pánico o RCE en el
  servidor/cliente).
* **Instalación de paquetes (`lpkg`)**: que un paquete `.lpak` o mod externo
  escape del directorio de instalación, sobrescriba archivos fuera de lo
  previsto o instale capacidades no declaradas.

Se consideran bugs normales (no vulnerabilidades):

* Que el usuario pueda configurar el motor para que falle o deje de funcionar.
* Fallos de render/ventana que la app Android degrada con logs (la app está
  diseñada para loguear y degradar, no para paniquear).
* El protocolo TCP básico de `lserver`/`lclient` no va cifrado y el login del
  servidor dedicado actual envía las credenciales por TCP (documentado; no
  exponerlo a redes no confiables). El crate `lsecure` implementa SRP-6a
  (RFC 5054) y TLS con rustls+ring, pero su cableado al servidor dedicado
  todavía no está en `master`.
* Trampas de cliente en el juego (movement cheat) y los APK `app-debug.apk`
  firmados con clave de depuración (builds de desarrollo/prueba).

Si dudas si algo es vulnerabilidad, repórtalo en privado para triage.

## Cómo reportar

Reporta vulnerabilidades en privado mediante los GitHub Security Advisories
del fork:

* https://github.com/manuelburguitox-design/luanti/security/advisories/new

No abras un issue público antes de que exista un arreglo publicado. Incluye
commit/versión afectada, pasos para reproducir e impacto.

Si el fallo también afecta al Luanti original (upstream), repórtalo además
a su equipo: https://github.com/luanti-org/luanti/security/advisories/new o
security@luanti.org.
