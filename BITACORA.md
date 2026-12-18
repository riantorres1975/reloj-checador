# Bitácora de cambios — Reloj Checador

## 2026-12-17

- **Inicio del proyecto.** Programa en Rust, multiplataforma (Windows / Mac / Linux), para el checador Steren CLK-960 (IP 192.168.68.101, puerto 4370).
- Se verificó que el checador responde en el puerto 4370, que es el protocolo ZKTeco.
- **`src/zk.rs`** (Claude): conexión directa al checador con el protocolo ZKTeco. Lee los usuarios y las checadas. Soporta contraseña de comunicación. No requiere la licencia de Steren.
- **`src/main.rs`** (Claude):
  - Servidor web local en http://localhost:8080 que abre el navegador solo.
  - Datos guardados en `checador.json`, junto al ejecutable. Se escribe de forma segura para que el archivo no se corrompa.
  - Horarios con entrada y salida, comida opcional (salida y regreso), tolerancia y días laborales.
  - Reporte por rango de fechas con entrada, comida, salida, horas trabajadas, retardos, faltas, salida anticipada, comida excedida y checadas incompletas o dobles.
  - Pruebas unitarias del cálculo del reporte.
- **`src/index.html`** (Claude, versión inicial): pestañas Reporte, Empleados, Horarios y Checador, más exportación a CSV para Excel.
- Rust instalado (rustup, toolchain `stable-x86_64-pc-windows-gnu` 1.100.1).
- **Corrección (Claude):** la compilación fallaba por falta de `dlltool` en la función de reloj de `chrono`. Se quitó esa función. Ahora la fecha de "hoy" la manda el navegador (`/api/reporte?...&hoy=`).
- `cargo test`: 2 de 2 pruebas pasan.
- **Interfaz gráfica (Codex), terminada.** Cambios en `src/index.html`:
  - Diseño moderno y adaptable al celular.
  - Filtro por empleado.
  - Resumen arriba del reporte: asistencias, retardos, faltas y horas.
  - Indicador mientras sincroniza.
  - Aviso de cambios sin guardar.
  - Formularios accesibles.
  - El CSV exporta solo lo que está filtrado.
  - Sin dependencias externas.
  - Codex la probó en Chrome con datos simulados.
- **Corrección (Claude):** la interfaz ahora envía `hoy` en `/api/reporte`.
- **Pruebas de funcionamiento** con el checador real asignadas a un agente: terminadas (resultado abajo). Solo lectura, sin modificar nada del reloj.

### Resultado de las pruebas con el checador real (agente de pruebas)
- Conexión exitosa con el CLK-960 (firmware Ver 6.60, plataforma AK3750WIFI_TFT) en unos 1.2 s.
- Se leyeron los **6 empleados** con nombre e ID correctos. Al sincronizar dos veces no se duplica nada.
- **No hay checadas en el reloj**: el registro de asistencias aparece vacío. Al principio el reloj anunció unos 10 KB y minutos después estaba vacío. Hay que confirmar si otro programa (por ejemplo, el de Steren) está descargando y borrando las checadas.
- Errores con mensajes claros. Si la IP no responde, el aviso llega en 5 s.
- **Correcciones del agente:**
  - `zk.rs`: el firmware no reporta cuántos registros tiene; ahora el tamaño de cada registro se detecta solo.
  - Checadas de 8 bytes: el número interno se traduce al ID del empleado.
  - `main.rs`: acentos dañados en los mensajes.
  - `main.rs`: acepta `checador.json` con BOM.
  - `main.rs`: las respuestas se envían con charset utf-8.
  - Prueba nueva en `zk.rs`.
- **Correcciones (Claude), a partir de lo que encontró el agente:**
  - El reporte acepta un rango máximo de 1 año.
  - Si no se checó la comida, se descuenta la comida del horario en las horas trabajadas.
  - No se puede guardar un horario con la comida a medias.
- `cargo test`: 3 de 3 pruebas pasan. Ejecutable final en `target\release\reloj-checador.exe`.

### Reloj restaurado de fábrica (pedido por el usuario)
- Respaldo previo de los 6 empleados (ID y nombre) en `respaldo_reloj_2026-12-17.json`. No había checadas. **Las huellas no se pudieron respaldar** con este firmware.
- Borrado por red (comandos ZKTeco CLEAR_DATA y CLEAR_ATTLOG), no desde el menú, para que el reloj conserve su IP 192.168.68.101.
- Verificado: el reloj quedó con 0 empleados y 0 checadas, reactivado, y su hora es correcta. Ya no tiene administrador, así que el menú queda abierto.
- Los nombres de los empleados se conservan en `checador.json` (lista vaciada para la verificación; se recuperan con el respaldo).


### Primera descarga después del registro de empleados
- **Problema:** "Formato de checadas desconocido (1692 bytes)". Al analizar los datos crudos se vio que no eran checadas sino una **plantilla de huella** (firma "SS21").
- **Causa:** con el registro de asistencias vacío, el firmware 6.60 del CLK-960 devuelve la última huella en lugar de una lista vacía. Esto también explica los "10 KB que desaparecían" en las pruebas anteriores.
- **Corrección (Claude), `src/zk.rs`:** si los datos son una plantilla de huella, se toma como "sin checadas".
- **Resultado:** la descarga funciona; hay 0 checadas porque nadie ha checado todavía. Según el reloj, solo hay 1 empleado registrado.
- **Pendiente:** confirmar el formato de checadas reales cuando alguien cheque.

### Primeras checadas reales leídas
- El usuario registró solo su empleado (ID 1) para pruebas y quitó a un empleado que ya no trabaja.
- **Hallazgo:** el CLK-960 manda las checadas al final de los datos, después del bloque de la huella, en registros de **22 bytes**: uid en los bytes 0-1, ID en texto, tipo de verificación en el byte 12 y hora en los bytes 13-16. La corrección anterior ("si hay huella, no hay checadas") las descartaba.
- **Corrección (Claude), `src/zk.rs`:** nueva función `clk960()` que lee esos registros desde el final de los datos. Prueba nueva `checadas_clk960` con los bytes reales del reloj.
- **Verificado con el reloj:** se descargaron 2 checadas, del empleado de prueba (ID 1) a las 12:15:37 y 12:22:19, y el reporte las muestra. `cargo test`: 4 de 4 pruebas pasan.

### Varios horarios por empleado (pedido por el usuario)
- **Necesidad:** horario de lunes a viernes de 9 a 14 y de 16 a 19, y los sábados de 9 a 15.
- **Cambio (Claude), `src/main.rs`:** el empleado ahora tiene `horarios` (una lista) en lugar de un solo `horario`. Cada día se usa el horario que incluye ese día de la semana. Los datos guardados con el formato anterior se siguen leyendo.
- Prueba nueva `varios_horarios_por_empleado` con este horario real. `cargo test`: 5 de 5 pruebas pasan.
- **Interfaz** asignada a Codex: elegir varios horarios por empleado. En curso.
- **Interfaz (Codex), terminada:** casillas para elegir varios horarios por empleado, advertencia si dos horarios comparten un día, al borrar un horario se quita de los empleados, y texto de ayuda para el sábado. Codex la probó en Chromium con datos simulados.
- **Correcciones (Claude):**
  - Al abrir el programa, el formato anterior (un solo `horario`) se convierte a la lista `horarios`, para que la pantalla lo muestre.
  - Horas negativas: con una jornada corta se descontaban 2 h de comida y salía "-1:-53". Ahora la comida del horario solo se descuenta si las checadas cubren el horario de comida, y las horas nunca bajan de 0. Se agregó un caso a la prueba.
- **Configurado (Claude):** horarios "Lunes a viernes" (09:00-14:00 / 16:00-19:00, L-V) y "Sábado" (09:00-15:00), los dos asignados al empleado de prueba (ID 1).
- Apareció un empleado nuevo desde el reloj con el ID 2. En el programa ya existía la misma persona con el ID 02, que es otro ID; el usuario debe dejar solo uno.

### Versión 1.0.0: ejecutable para Windows (pedido por el usuario)
- **Programa (Claude):**
  - Corre sin ventana negra.
  - Se registra para arrancar con Windows en `HKCU\...\Run` con `--oculto`, sin abrir el navegador.
  - Una sola instancia: si ya está abierto, al volver a abrirlo solo se abre la página.
  - Descarga automática cada 15 minutos, configurable.
  - Respaldo diario en `respaldos/`; se conservan 30.
  - Si `checador.json` se daña, se aparta y se recupera el último respaldo.
  - Consultar y ajustar la hora del reloj (`CMD_GET_TIME` y `CMD_SET_TIME`; es el único comando que escribe en el reloj).
  - Botón para cerrar el programa.
  - La descarga ya no bloquea la pantalla mientras espera la red.
- **Corrección (Claude):** justo después de otra sesión, el CLK-960 a veces contesta la hora vacía. Ahora se reintenta (3 intentos). Verificado 4 de 4 veces con el reloj.
- **Interfaz (Codex):**
  - Estado de la última descarga y alertas de conexión.
  - Pestaña Checador con descarga automática, inicio con Windows, hora del reloj, versión y cierre.
  - Reporte con resumen por empleado, rangos rápidos (semana, quincena, mes), impresión y CSV de la vista activa.
- **Ícono (Codex):** reloj en los colores del logo The Full Party (`assets/icono.ico`, `icono.png` y `favicon.png`). Aparece en el `.exe`, en la pestaña del navegador y en el encabezado.
- **`build.ps1` (Claude):** pruebas, compilación y `dist\RelojChecador.exe` con ícono y datos de la empresa (vía `rcedit`).
- **Instalado:** `Documentos\Reloj Checador\RelojChecador.exe`, con acceso directo en el escritorio y arranque con Windows. Se conservan los datos existentes.
- **README** con capturas hechas con datos de ejemplo inventados. Se quitó la compilación para macOS y Linux: será solo para Windows.
- `cargo test`: 6 de 6 pruebas pasan.
- **GitHub:** repositorio privado https://github.com/riantorres1975/reloj-checador con el release v1.0.0 (RelojChecador.exe). No se suben los datos de empleados ni los respaldos.

### Versión 1.1.0: ventana propia y repositorio público (pedido por el usuario)
- **Claude:** el programa se abre en su propia ventana, que es Edge en modo aplicación (`--app`, perfil en `%LOCALAPPDATA%\RelojChecador\ventana`), sin pestañas ni barra de direcciones. Al cerrar la ventana sigue descargando en segundo plano. Si no hay Edge, usa el navegador predeterminado. Verificado: abre la ventana "Reloj Checador".
- Se eligió esto en lugar de un WebView embebido (wry/WebView2) porque este último necesita `dlltool` o MSVC para compilar.
- Se quitaron los nombres de empleados de la bitácora y se reescribió el historial de git antes de hacer público el repositorio.

### Versión 1.2.0: Chrome y vacaciones (pedido por el usuario)
- **Claude:** la ventana propia usa Google Chrome si está instalado (para todos los usuarios o solo para el usuario), si no Edge y, si no hay ninguno, el navegador predeterminado. Cada navegador tiene su propio perfil (`%LOCALAPPDATA%\RelojChecador\ventana-chrome` / `ventana-msedge`).
- **Claude:** vacaciones por empleado (`vacaciones: [{desde, hasta}]`, ambos días incluidos). En el reporte, un día laboral sin checadas dentro de las vacaciones aparece como **"Vacaciones"** en lugar de "Falta". Si el empleado checa en vacaciones, el día se calcula normal. El servidor valida las fechas al guardar. Prueba agregada en `dia_con_comida`.
- **Codex:** sección de vacaciones en la pestaña Empleados, insignia "Vacaciones" en el reporte y columna de vacaciones en el resumen.
- Se corrigieron los acentos dañados (mojibake) en la primera parte de esta bitácora.

### Versión 1.3.0: tiempo real y ventana maximizada (pedido por el usuario)
- **Claude:** la ventana se abre maximizada (`--start-maximized`). Verificado.
- **Claude:** prueba con el reloj: el CLK-960 acepta `CMD_REG_EVENT` (500) y avisa cada checada al instante (aviso de 32 bytes: id de texto, estado, tipo y hora en 6 bytes). Se recibieron 4 checadas de prueba del ID 1.
- **Claude:** `zk.rs` `escuchar()` y `evento_checada()`; hilo `tiempo_real` en `main.rs` que se queda conectado, guarda cada checada al momento y reconecta si se corta (o tras 5 min sin avisos). La descarga automática sigue como respaldo. `estado.tiempo_real` indica si está conectado. Prueba `evento_tiempo_real_clk960` con los bytes reales del reloj.
- **Codex:** indicador "En tiempo real" en la barra de estado; la pantalla consulta cada 10 s y recarga el reporte cuando llega una checada nueva.
- **Claude (backend de mejoras pedidas por el usuario):**
  - **Aviso al checar:** cada checada en tiempo real genera un evento con nombre, hora, tipo (Entrada, Salida a comer, Regreso de comida, Salida, Checada extra, Checada repetida) e incidencias del día. Nuevo `GET /api/eventos?desde=N`.
  - **Días festivos** (`festivos`): ese día nadie tiene falta ("Festivo: nombre").
  - **Permisos e incapacidades:** las ausencias del empleado tienen `tipo` (Vacaciones, Permiso, Incapacidad) y `nota`. Los datos de la versión 1.2 se leen como "Vacaciones".
  - **Checadas a mano:** `POST /api/checada` agrega una checada olvidada (con nota) o quita una. Las quitadas del reloj se guardan en `ignoradas` para que no regresen en la siguiente descarga. El día lleva la incidencia "Checada manual".
  - **Horas extra:** minutos después de la salida cuando pasan de la tolerancia (`extra`), o todo el tiempo en día no laboral.
  - **"Sin checar":** día laboral de hoy sin checadas (no es falta).
  - **Contraseña** opcional (`POST /api/clave`); con contraseña, las consultas a `/api/*` requieren el encabezado `X-Clave`.
  - Prueba nueva `festivo_manuales_y_aviso`; 8 de 8 pruebas pasan.
- **Codex:** aviso tipo notificación al checar, festivos, permisos, edición de checadas, horas extra, Excel con formato, panel "Hoy" y pantalla de contraseña.
- **Claude, notificación de Windows:** cuando la ventana está minimizada, en segundo plano o cerrada, cada checada muestra una notificación de Windows con el ícono del programa (notificación nativa de Windows (WinRT vía PowerShell, registrada como "Reloj Checador"; el texto va en variables de entorno y se escapa como XML)). Si la ventana está a la vista, solo sale el aviso de la pantalla (`/api/eventos?visible=1`).
- **Claude, revisión del horario con comida (pedida por el usuario):** con datos reales se vio que las checadas se asignaban solo por orden. Con 3 checadas en un día en curso (entrada, salida a comer, regreso), el regreso se tomaba como salida y marcaba "Salida anticipada". Ahora:
  - Cada checada va al momento del horario más cercano (entrada, salida a comer, regreso, salida), respetando el orden.
  - La primera checada siempre es la entrada, aunque llegue tarde.
  - Si alguien olvida una checada, las demás no se recorren.
  - Hoy, sin salida todavía, no se marca "incompletas" ni "salida anticipada".
  - El aviso al checar usa la misma asignación.
  - Pruebas con los casos reales; 8 de 8 pasan.
- **Codex, pantalla principal en "Hoy" (pedido por el usuario):** al abrir, el reporte muestra el día de hoy (botón "Hoy" antes de "Esta semana"). Primero salen quienes ya checaron, ordenados por hora de entrada, y luego "Sin checar" y las ausencias. A medianoche cambia solo al nuevo día. Las demás opciones siguen igual.
- Verificado: notificación de Windows con la ventana minimizada (confirmado por el usuario), versión 1.3.0 instalada y conectada en tiempo real.

### Versión 1.3.1: corrección de la descarga y borrado de checadas (pedido por el usuario)
- **Borrado de checadas para empezar de cero (pedido por el usuario):**
  - Antes se guardaron dos respaldos en `Documentos\Reloj Checador`: `respaldo_antes_de_borrar_checadas_2026-12-17.json` y `respaldo_reloj_checadas_2026-12-17.bin`.
  - Se borraron las checadas del reloj con `CMD_CLEAR_ATTLOG` (15) y también las del programa.
  - Los usuarios del reloj quedaron idénticos y las huellas siguen funcionando: el usuario checó después y el reloj lo reconoció. Esa checada de prueba también se borró.
- **Claude, falla encontrada:** el reloj manda como máximo 4096 bytes por lectura y entrega las checadas en páginas (bloque de huella + registros de 22 bytes + relleno). Con más de 4096 bytes, la descarga automática no veía las checadas nuevas; solo el tiempo real las captaba.
  - `read_buffer` ahora sigue leyendo desde lo recibido hasta completar.
  - `clk960` busca registros en todo el bloque y solo acepta los que coinciden con un usuario conocido (uid + id).
  - Verificado con la copia real del reloj: encuentra las 19 checadas. Prueba de varias páginas en `checadas_clk960`.
- Comprobado tras reiniciar la computadora: el programa arranca solo con `--oculto` y se conecta en tiempo real.
- **README y capturas actualizados** con datos inventados: pantalla "Hoy" con avisos, reporte, edición de checadas, resumen, empleados con ausencias, horarios con festivos y checador.

### Versión 1.4.0: más moderno y fácil de ver de un vistazo (pedido por el usuario: "aplica todas")
- **Claude (backend, 9 pruebas pasan):**
  - Cada fila del reporte trae el horario esperado del día (`horario`), para la línea de tiempo y el estado en vivo.
  - **Alerta "no ha llegado":** aviso de Windows, una vez al día por persona, si alguien no ha checado `alerta_minutos` (15 por defecto) después de su entrada. No avisa si tiene ausencia o es festivo. La hora local se lee con `GetLocalTime` de Windows; chrono sin `clock` no tiene zona horaria.
  - **Vacaciones por ley** (LFT, reforma 2023: 12 días el primer año, +2 por año hasta el 5.º, luego +2 cada 5 años) según la fecha de ingreso; los días tomados son días laborales de "Vacaciones" en el año de servicio en curso. `GET /api/vacaciones`.
  - **Nómina:** horas normales y extra por empleado; las primeras 9 horas extra de cada semana se pagan dobles y las demás triples (LFT art. 67-68). Pago con el sueldo por hora del empleado. `GET /api/nomina`.
  - Empleado: `ingreso` y `sueldo_hora`. `/api/datos` trae `ahora` (hora local de la PC).
  - Verificado en una copia de ejemplo: la hora local coincide con Windows; 3 años de antigüedad dan 16 días; 63 min extra a $85.50 dan $179.55.
- **Codex:** estado en vivo por empleado, línea de tiempo del día, calendario del mes, estadísticas con comparación contra el periodo anterior, ficha del empleado con vacaciones por ley, modo oscuro (automático/claro/oscuro), modo pantalla para tele (`/?pantalla`) y vista de nómina con Excel y CSV.
- **Claude, revisión con capturas de una copia de ejemplo (sin errores en la página):** con un rango que incluía días futuros, las estadísticas comparaban 2 días contra 16. Codex lo corrigió: ahora se usan solo los días transcurridos, contra el mismo número de días anteriores. El servidor ahora también entrega la página en `/?pantalla`.
- README con 13 capturas nuevas (datos inventados). Instalado y conectado en tiempo real.

## 2026-12-18

### Versión 1.5.0: listo para 50+ empleados y áreas (pedido por el usuario)
- **Claude (backend, 9 pruebas pasan):** cada empleado tiene ahora un campo `area` (texto libre, por ejemplo "Cocina" o "Ventas"). Los datos guardados antes se leen con el área vacía.
- **Codex (terminado):**
  - **Empleados:** buscador sin importar acentos, filtro por área, orden por nombre, ID o área, y contador "Mostrando X de Y". La lista es compacta y se edita al hacer clic en una fila. El campo de área sugiere las áreas que ya existen.
  - **Pantalla principal:** buscador y filtro por área. Las tarjetas de estado filtran al hacer clic. Se puede agrupar por área con "presentes/total".
  - **Tablas:** compactas y con encabezado fijo.
  - **Exportaciones:** el área sale en detalle, resumen, nómina, Excel y CSV.
  - Los filtros se recuerdan por pestaña. El modo pantalla agrupa por área.
- **Claude, revisión con una copia de ejemplo de 52 empleados inventados:**
  - Las capturas en claro, oscuro y modo pantalla salen sin errores en la página.
  - La búsqueda "garcia" encuentra 3 de 52.
  - El filtro Cocina da 6/8 presentes.
  - El área editada en la interfaz se guarda en `checador.json`.
- Instalado: se respaldaron los datos en `respaldo_antes_v15_2026-12-18.json`. El programa conserva los 5 empleados y las 3 checadas, y sigue en tiempo real.
- README y capturas `hoy.png`, `empleados.png` y `pantalla.png` actualizados con datos inventados.

### Versión 1.6.0: pestaña Horarios rediseñada (pedido por el usuario: "esa interfaz es algo tosca")
- **Codex (terminado):**
  - **Lista compacta:** cada horario muestra sus días en chips, la jornada con una barra del día, la comida, la tolerancia, las horas por día y por semana, y cuántos empleados lo usan.
  - **Edición al hacer clic:**
    - Interruptor "Tiene horario de comida".
    - Atajos de días Lun-Vie, Lun-Sáb y Todos.
    - Vista previa en vivo.
    - Validación en línea: la salida después de la entrada, la comida dentro de la jornada, al menos un día y sin nombres repetidos.
    - Botón para duplicar. Al quitar un horario se pide confirmación con la lista de empleados que lo usan.
  - **Aviso de días repetidos:** si un empleado tiene dos horarios en el mismo día, el programa lo avisa y usa el primero.
  - **Otros:** buscador cuando hay muchos horarios, ayuda que se puede plegar, y festivos ordenados con los ya pasados en gris.
  - **Datos:** el formato no cambia.
- **Claude, revisión con 52 empleados inventados (sin errores en la página):**
  - Una salida antes de la entrada se marca en rojo y no se guarda. Al corregirla se guarda bien.
  - El aviso de días repetidos aparece.
  - Al quitar "Sábado", la confirmación lista a sus 35 empleados.
  - Se ve bien en claro, oscuro y celular.
- **Instalado:**
  - Datos respaldados en `respaldo_antes_v16_2026-12-18.json`.
  - Se conservan los 5 empleados, los 6 horarios y las 3 checadas, en tiempo real.
- **Limitación:** no hay turnos que crucen la medianoche; el cálculo tampoco los soporta.

### Versión 1.7.0: pestaña Checador rediseñada (pedido por el usuario)
- **Claude (backend, 9 pruebas pasan):**
  - `GET /api/info_reloj`, solo lectura: tiempo de conexión, hora del reloj y usuarios registrados en él.
  - `POST /api/abrir_carpeta`: abre la carpeta de datos.
  - `/api/datos` trae `carpeta` y la lista de `respaldos`.
- **Codex (terminado):**
  - **Estado del reloj:** tarjeta en verde, ámbar o rojo con qué revisar si falla; IP; tiempo de respuesta; hora del reloj contra la de la PC, con ajuste; última descarga; checadas; y empleados en el reloj.
  - **Comparación** de los empleados del reloj con los del programa, con enlace a cada uno.
  - **Secciones compactas** con interruptores: conexión plegable, automático, seguridad, datos y respaldos, y "acerca de".
- **Claude, prueba con el reloj real (solo lectura):** responde en 183 ms y su hora coincide con la PC. Detectó correctamente que el ID 5 está en el programa y no en el reloj.
- **Error encontrado y corregido (Claude):** la descarga fallaba con "Formato de checadas desconocido (66 bytes)".
  - Causa: tras borrar las checadas, el CLK-960 manda los registros de 22 bytes sin el bloque de huella "SS21".
  - Corrección: ahora se reconocen las dos formas, y el conteo del reloj decide el tamaño, para no confundirlos con registros de 8 o 16 bytes.
  - Prueba nueva en `checadas_clk960`. Verificado contra el reloj real: descarga sin error.
- **Mejora (Claude):** al conectarse o reconectarse, el tiempo real primero descarga lo que se checó mientras no había red. Esto también ocurre cada 5 minutos sin eventos, aunque la descarga automática esté apagada. Si la descarga falla, el tiempo real sigue funcionando.
  - Antes, con la descarga automática en 0 (como está instalada), las checadas hechas durante un corte de red no llegaban hasta descargarlas a mano.
- Instalado; los datos se respaldaron en `respaldo_antes_v17_2026-12-18.json`. Las capturas del README se tomaron con datos inventados.

### Prueba de seguridad (pedida por el usuario: "evitar comprometer la información de los empleados y de la empresa")
- **Claude, preparación:**
  - Variable `RC_PUERTO` para correr una copia de pruebas en otro puerto sin tocar la instalada.
  - Una copia así no modifica el inicio de Windows. Antes, cualquier copia de ejemplo reescribía la entrada `Run` con su propia configuración; se verificó que la de la instalada estaba intacta.
- **Agente de pruebas: resultados (copia aislada, puerto 8099):**
  - **Alto (A1), CSRF:** sin contraseña, cualquier página web abierta en la PC podía borrar empleados, cambiar la contraseña, cerrar el programa y cambiar la hora del reloj real.
  - **Medio (M1), DNS rebinding:** un sitio podía leer todos los datos.
  - **Medio (M2), contraseña:** se guardaba en texto, sin límite de intentos (7,430 por segundo).
  - **Medio (M3), reloj falso:** podía agotar la memoria (32 GB en 10 s).
  - **Bajo:**
    - B1: el respaldo del día se sobreescribía con los datos ya dañados.
    - B2: un minuto de alerta enorme mataba las alertas.
    - B3: un reloj falso podía lanzar muchas notificaciones.
    - B4: las rutas del reloj congelaban la pantalla.
    - B5: el cuerpo de una petición no tenía límite.
  - **Bien:**
    - No hay XSS en ninguna pestaña.
    - CSV/Excel sin fórmulas.
    - No hay inyección de comandos en las notificaciones.
    - Rutas exactas, sin path traversal.
    - El servidor solo escucha en 127.0.0.1.
    - El repositorio no tiene datos reales ni secretos.
    - Los permisos de la carpeta de datos son solo del usuario.
- **Versión 1.7.1, correcciones (Claude, 10 pruebas pasan, prueba nueva `seguridad_origen_y_clave`):**
  - **A1, M1:** `/api/*` exige que `Host` sea este equipo, que `Origin`, si viene, sea el mismo, y que venga el encabezado propio `X-Clave`. Si no, responde 403.
  - **M2:** contraseña con sal y SHA-256 iterado (`s2$sal$hash`, crate `sha2`) y comparación de tiempo constante. Tras 5 fallos seguidos, cada intento tarda 2 s. La contraseña vieja en texto se convierte al arrancar.
  - **M3:** topes en zk.rs (paquete de 1 MB, buffer de 64 MB, nada de datos de más). La IP del reloj debe ser de la red local.
  - **B1 a B5:**
    - B1: el respaldo del día guarda el estado de antes del primer cambio.
    - B2: los minutos van de 0 a 1440.
    - B3: máximo una notificación cada 2 s.
    - B4: las rutas del reloj van en otro hilo.
    - B5: el cuerpo de una petición tiene un límite de 10 MB.
  - **Verificado por Claude en una copia aislada (puerto 8098):**
    - La pantalla carga, guarda, pide la contraseña y entra.
    - La contraseña queda como hash.
    - Una página ajena, una petición sin `X-Clave` o un `Host` falso reciben 403; la petición legítima recibe 200.
- **Agente, segunda pasada contra la 1.7.1:**
  - Corregidos: A1, M1, M3 y B1 a B4.
  - Parciales:
    - M2: la contraseña en texto quedaba en el respaldo del día de la conversión, y la espera de 2 s congelaba la pantalla.
    - B5: tiny_http reservaba memoria por su cuenta.
  - **Nuevo (medio):** una sola petición con `Content-Length: 200000000000` tumbaba el programa. Causa: el `Drop` de `EqualReader` en tiny_http 0.12 hace `vec![0; restante]`. El problema ya existía antes.
- **Correcciones finales (Claude):**
  - **tiny_http:** copia propia en `vendor/tiny_http` (`[patch.crates-io]`). El `Drop` ya no vacía ni reserva lo que falta del cuerpo; si sobra, esa conexión no se reutiliza.
  - **Intentos fallidos:** se responde 429 al instante durante los 2 s de bloqueo, sin congelar la pantalla.
  - **Contraseña vieja en texto:** al convertirla también se reemplaza en `checador.json` y en todos los `respaldos/*.json`.
- **Verificado por Claude en una copia aislada:**
  - La petición gigante responde 403 y el programa sigue vivo con 2 MB.
  - 5 fallos dan 401, después 429 al instante, y a los 2 s la contraseña correcta entra.
  - No queda texto de la contraseña en ningún archivo.
  - La pantalla funciona normal.
- **Instalado:** 1.7.1, con respaldo en `respaldo_antes_v171_2026-12-18.json`. Tiempo real activo; una petición sin `X-Clave` recibe 403. La entrada de inicio de Windows está intacta.
- **Riesgos que quedan (bajos):**
  - Un programa ya instalado en la PC podría mantener una conexión abierta sin mandar nada (tiny_http no tiene tiempo de espera), aunque ese programa también podría cerrar este directamente.
  - El protocolo del reloj no autentica al equipo.
  - Los datos en disco no están cifrados; se recomienda contraseña de Windows y BitLocker.

### Versión 1.8.0: bajas, tarjeta para firmar, historial, áreas, memoria del reloj, actualizaciones y celular (pedido: "aplica todas", sin los cálculos de nómina)
- **Claude (backend, 11 pruebas pasan, prueba nueva `baja_e_historial`):**
  - **Bajas:** `Empleado.baja` con fecha. No hay filas ni avisos después de esa fecha, y el historial anterior se conserva.
  - **Historial de cambios** (`GET /api/historial`, últimos 5,000) registra:
    - Checadas agregadas o quitadas a mano, con su nota.
    - Empleados agregados, eliminados, editados (qué campos), dados de baja o reactivados.
    - Horarios, festivos, configuración y contraseña.
    - Ajuste de hora del reloj, empleados nuevos que llegan desde el reloj y actualizaciones del programa.
  - **Memoria del reloj:** el CLK-960 no informa su capacidad (`CMD_GET_FREE_SIZES` responde 4 bytes en cero; verificado con el reloj real, solo lectura).
    - Se cuenta cuántas checadas hay en el reloj al descargar (`estado.checadas_en_reloj`).
    - La capacidad se puede editar (`config.capacidad_reloj`); por defecto 50,000, como la del CLK-915.
  - **Actualizaciones:**
    - `GET /api/actualizacion` consulta la última versión en GitHub con PowerShell, para no agregar un cliente HTTPS.
    - `POST /api/actualizar` descarga solo desde las versiones publicadas de este repositorio y verifica que el archivo sea un ejecutable (`MZ`, más de 100 KB).
    - Renombra el programa en uso a `.viejo.exe` y se reinicia solo. El `.viejo.exe` se borra en el siguiente arranque.
  - **Acceso desde el celular** (`config.acceso_red`):
    - Escucha en la red solo si hay contraseña; no se puede quitar la contraseña mientras esté activo.
    - El `Host` debe ser `localhost` o una IP (privada si el acceso está activo), nunca un dominio; así el DNS rebinding sigue bloqueado.
    - `Origin` debe ser igual a `Host`.
    - Al cambiar esta opción, el programa se reinicia solo. `url_red` trae la dirección que se abre desde el celular.
  - **Verificado en una copia aislada:**
    - La consulta a GitHub responde: 1.7.1, sin versión nueva.
    - La baja queda en el historial.
    - El acceso desde la red se rechaza sin contraseña.
- **Codex (terminado):**
  - **Bajas:** dar de baja y reactivar, filtro Activos/Bajas/Todos, y aviso de "dado de baja pero sigue en el reloj".
  - **Tarjeta de asistencia imprimible:** desde el Reporte, una tarjeta por empleado del filtro; también desde la ficha.
  - **Pestaña Historial:** búsqueda, filtro por tipo y fechas, y exportación a CSV y Excel.
  - **Asistencia por área** en Estadísticas y en el Resumen, con Excel por área.
  - **Barra de memoria del reloj:** ámbar desde el 80 %, rojo desde el 95 %.
  - **Actualizaciones:** buscar y aplicar, con un aviso diario discreto.
  - **Acceso desde el celular:** interruptor, dirección y código QR generado en la página.
- **Claude, revisión con 52 empleados inventados (copia aislada):**
  - El QR se decodifica con OpenCV a la dirección exacta (`http://192.168.68.50:8080`).
  - "Imprimir tarjetas" filtrado por Cocina genera un PDF de 8 páginas, una tarjeta por empleado, con logo, tabla, totales y firmas.
  - El historial, las bajas (49 de 52 activos), las estadísticas por área y la barra de memoria al 85 % se ven bien, sin errores en la página.
- **Instalado:**
  - Datos respaldados en `respaldo_antes_v18_2026-12-18.json`.
  - Se conservan los 5 empleados, las checadas y la contraseña (hash).
  - Conexión al reloj establecida. El servidor sigue solo en 127.0.0.1, porque el acceso por red está apagado.
- **Pendiente por decisión del usuario:** día festivo trabajado (pago triple), prima dominical y prima vacacional.

### Versión 1.8.1: inicio de registros (pedido: "borra todas las faltas antes del 18 para empezar desde hoy")
- Las faltas no se guardan; se calculan para los días con horario sin checadas. Antes del 18 no hay checadas, porque se borraron el 17 para empezar de cero.
- **Claude:** `config.inicio` ("YYYY-MM-DD"). Antes de esa fecha no se generan filas para nadie: ni faltas, ni calendario, ni estadísticas. No se usó la fecha de ingreso porque esa cuenta para las vacaciones por ley. Prueba agregada en `baja_e_historial`; 11 pruebas pasan.
- **Datos del usuario:**
  - Respaldo en `respaldo_antes_inicio_2026-12-18.json`.
  - Inicio de registros 2026-12-18, anotado en el historial. Instalada la 1.8.1, conectada al reloj.
- **Verificado con una copia de los datos** (se borró al terminar): el reporte del 1 al 18 de diciembre tiene 0 faltas y solo filas del 18.
- Por ahora la fecha se cambia solo editando el archivo de datos. Falta un campo en la pantalla, que corresponde a Codex.

### Versión 1.8.2: no se registró una "salida a comer" (reportado por el usuario)
- **Diagnóstico (lectura del reloj, solo lectura):** el reloj sí tenía la checada de ID 1 a las 14:00:56. Fallaron dos cosas:
  1. **Tiempo real:** tras 5 min sin checadas se reconecta, y antes esperaba 10 s desconectado. La checada cayó en ese hueco (13:45 instalado, luego 13:50, 13:55, 14:00).
  2. **Descarga de respaldo:** con 4 checadas el buffer mide 88 bytes, múltiplo de 8. El CLK-960 no informa el conteo (`CMD_GET_FREE_SIZES` responde vacío), así que se leyó como 11 registros de 8 bytes y se guardaron 11 checadas basura (IDs 0, 9, 50, 18177… con años 2000 a 2086). Con 3 checadas (66 bytes) no pasaba.
- **Correcciones (Claude, 11 pruebas pasan):**
  - **zk.rs:** primero se intenta el formato CLK-960. Si todo el buffer son registros de 22 bytes de usuarios conocidos, o trae el bloque "SS21", es CLK-960. Prueba nueva con los 88 bytes reales del reloj, que dan exactamente las 4 checadas.
  - **Tiempo real:** reconecta de inmediato tras los 5 min normales; solo espera 10 s si la conexión falló rápido.
  - **Checadas que llegan por la descarga** de hace 20 min o menos (las que el tiempo real no alcanzó): avisan igual, en pantalla y en Windows (`avisar_checada`).
- **Datos del usuario:**
  - Respaldo en `respaldo_antes_limpieza_2026-12-18.json`.
  - Se quitaron las 11 checadas basura, anotado en el historial. Al arrancar la 1.8.2 se descargó la de las 14:00:56; el programa coincide con el reloj (4 checadas).
  - El usuario había agregado a mano 14:04 (ID 1) y 14:05 (ID 2) con la nota "No funciona el reloj". La de ID 1 duplica la real; se le consultó si quitarla.

### Versión 1.8.3: el tiempo real dejó de avisar (reportado por el usuario)
- **Diagnóstico (con el reloj real):** la conexión seguía abierta, pero el reloj no mandaba avisos. Después de **cualquier descarga** (la del programa al reconectar cada 5 min, la pestaña Checador o "Descargar"), el CLK-960 se queda en pantalla con **"Sincronizando"** y no avisa checadas hasta recibir `CMD_ENABLEDEVICE` (1002). El programa nunca lo mandaba. Por eso las de 16:05 y 16:08 solo llegaron con la siguiente descarga.
- **Prueba:** una descarga deja el reloj en "Sincronizando"; al mandar 1002 vuelve a lo normal y la siguiente checada llega en tiempo real en unos 4 s. Abrir y cerrar una conexión sin descargar no afecta.
- **Corrección (zk.rs):** `habilitar()` (ENABLEDEVICE) al terminar cada lectura de datos, y también al cerrar la conexión (por si falla a media descarga). 11 pruebas pasan.
- **Instalada:** respaldo en `respaldo_antes_v183_2026-12-18.json`. Al arrancar descargó y la checada de 16:16:29 llegó en tiempo real en 4 s.
- El usuario ya había quitado por su cuenta la checada manual duplicada de ID 1 de las 14:04.

### Versión 1.8.4: cerrar bien la conexión con el reloj
- Al cerrar, el programa mandaba ENABLEDEVICE y EXIT sin esperar respuesta. Ahora espera cada respuesta, con un límite de 2 s. No era la causa del "Procesando" (ver 1.8.5), pero es lo correcto.

### Versión 1.8.5: el reloj se quedaba en "Procesando" (reportado por el usuario)
- **Síntoma:** al darle "Probar conexión" (la pestaña Checador también lo hace sola al entrar), la pantalla del CLK-960 mostraba "Procesando" unos 30 a 60 s, aunque el programa respondía en 0.2 s.
- **Diagnóstico con el reloj real (el usuario miraba la pantalla):**
  - Leer la hora: no lo provoca.
  - Leer la lista de usuarios (`CMD_USERTEMP_RRQ`): **sí** lo provoca, siempre.
  - No lo quitan ni FREE_DATA, ni ENABLEDEVICE, ni REFRESHDATA (1013).
  - Además el programa leía los usuarios en cada reconexión del tiempo real, cada 5 min.
- **Corrección:** los usuarios del reloj se guardan en memoria (`estado.usuarios_reloj`). Solo se vuelven a leer:
  - al arrancar;
  - con "Descargar checadas";
  - cuando una checada trae un usuario desconocido (`zk::conocidos`: todo el buffer deben ser registros CLK-960 de usuarios guardados).

  "Probar conexión" usa la lista guardada.
- **Consecuencia:** un empleado registrado en el reloj aparece en la comparación cuando cheque por primera vez, al dar "Descargar checadas" o al reiniciar el programa.
- **Verificado por el usuario:** "Probar conexión" ya no pone el reloj en "Procesando" y la notificación de su checada llegó. 11 pruebas pasan; hay prueba nueva de `conocidos`.

### Versión 1.8.6: sin reconexiones cada 5 min (reportado por el usuario)
- **Síntoma:** con la 1.8.5, el reloj se ponía 10 a 15 s en "Procesando" cada 5 min sin checadas. Era la reconexión del tiempo real, que descarga las checadas al reconectar.
- **Corrección (zk.rs `escuchar`):** si pasan 5 min sin avisos, pregunta la hora (`CMD_GET_TIME`) por la misma conexión. Esa consulta no provoca "Procesando". Solo si a los siguientes 5 min sigue sin respuesta se corta, se reconecta y se descarga.
- **Verificado:**
  - El reloj contesta la hora en una sesión con REG_EVENT activo (prueba directa).
  - Instalada a las 17:20; la conexión siguió siendo la misma de 17:20 a 17:32, con revisiones a las 17:25 y a las 17:30. 11 pruebas pasan.
