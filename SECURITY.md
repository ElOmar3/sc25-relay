# Política de Seguridad

## Reporte de vulnerabilidades

Si detectas una vulnerabilidad de seguridad (por ejemplo, denegación de servicio en el parser de paquetes, asignación de memoria descontrolada, suplantación de sesión del túnel o fugas de estado entre peers), por favor **no abras un issue público** con detalles explotables.

En su lugar:

1. Usa la pestaña **Security → Advisories → Report a vulnerability** de este repositorio en GitHub (Private Vulnerability Reporting), o
2. Contacta directamente al mantenedor (`ElOmar3`) indicando versión/commit afectado, pasos mínimos de reproducción e impacto estimado.

Nos comprometemos a acusar recibo y evaluar el reporte a la brevedad.

## Modelo de transporte y privacidad del tráfico

- **Reenvío íntegro sin alteración de datagramas:** el túnel encapsula y reenvía los datagramas UDP nativos de Survivalcraft 2.5 tal como los genera el juego, preservando sus fronteras de paquete y su contenido original.
- **Sin cifrado adicional sobre el tráfico del juego en Fase 1/MVP:** el protocolo UDP nativo de Survivalcraft 2.5 viaja en claro (con autenticación basada en hash/HMAC propia del juego para contraseña y nonce de conexión). No compartas contraseñas reutilizadas en otros servicios al hostear partidas.
- **Parsers defensivos:** los decodificadores de `sc25-proto` validan límites de longitud antes de asignar memoria y evitan `unwrap()`, `expect()` y `panic!()` en rutas de red.
