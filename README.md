# Reloj Checador

<img src="assets/icono.png" width="96" align="right" alt="">

Programa para controlar la asistencia de los empleados con el checador **Steren CLK-960**, y con otros relojes compatibles con el protocolo ZKTeco. Funciona sin la licencia del software del fabricante.

- Un solo `RelojChecador.exe` para Windows, sin instalar nada.
- Se abre en su propia ventana, sin pestañas ni barra de direcciones. Sigue trabajando en segundo plano y arranca solo al encender la computadora.
- Recibe las checadas **en tiempo real**: aparecen en el reporte segundos después de checar. Además descarga todo de forma automática (cada 15 minutos por defecto) como respaldo y guarda un respaldo diario.
- Horarios con entrada y salida, comida opcional, tolerancia y días laborales. Cada empleado puede tener varios horarios, por ejemplo "Lunes a viernes" y "Sábado".
- Al checar aparece un aviso con nombre, hora y tipo de checada (entrada, comida, salida). Con la ventana minimizada o cerrada sale como notificación de Windows.
- La pantalla principal muestra el día de hoy: quién ya llegó, quién no ha checado, retardos y ausencias.
- Vacaciones, permisos, incapacidades y días festivos: esos días no cuentan como falta.
- Corrección de checadas a mano (agregar una olvidada con nota, o quitar una), horas extra y exportación a Excel (.xlsx) con formato.
- Contraseña opcional para abrir el programa.
- Reporte por fechas con entrada, comida, salida, horas trabajadas, horas extra, retardos, faltas, salidas anticipadas, comida excedida y checadas incompletas. Tiene resumen por empleado, se puede imprimir y exporta a CSV y Excel.
- Ajusta la hora del reloj con la hora de la computadora.

![Pantalla principal: el día de hoy y avisos de checada](docs/capturas/hoy.png)

## Instalación

1. Descarga `RelojChecador.exe` desde la página de **[Releases](../../releases)**.
2. Ponlo en una carpeta fija, por ejemplo `Documentos\Reloj Checador`. Ahí mismo se guardan los datos (`checador.json`) y los respaldos (`respaldos/`).
3. Ábrelo y crea un acceso directo en el escritorio. Se abre la ventana del programa y queda registrado para arrancar con Windows. Lo puedes desactivar en la pestaña Checador.
4. En la pestaña **Checador**, escribe la IP del reloj. Normalmente el puerto es 4370 y la contraseña de comunicación es 0.

Al cerrar la ventana, el programa sigue descargando checadas en segundo plano. Para volver a verlo, abre el acceso directo. Para cerrarlo usa el botón **Cerrar el programa** de la pestaña Checador.

## Uso

| | |
|---|---|
| **1. Horarios y festivos.** Crea un horario por cada grupo de días. Deja la comida vacía si ese horario no tiene comida. Abajo están los días festivos, con un botón para cargar los oficiales de México. | ![Horarios](docs/capturas/horarios.png) |
| **2. Empleados.** Aparecen solos al descargar las checadas. Marca los horarios de cada uno. El **ID** debe coincidir con el número del empleado en el reloj. Aquí se registran vacaciones, permisos e incapacidades. | ![Empleados](docs/capturas/empleados.png) |
| **3. Checador.** IP, descarga automática, inicio con Windows, sonido al checar, contraseña y hora del reloj. | ![Checador](docs/capturas/checador.png) |
| **4. Hoy.** Al abrir, el programa muestra el día de hoy: presentes, sin checar, retardos y ausencias. Cada checada aparece al momento con un aviso. | ![Hoy](docs/capturas/hoy.png) |
| **5. Reporte.** Elige el periodo (hoy, semana, quincena, mes o fechas a mano) y el empleado. Se imprime o se exporta a CSV y Excel. | ![Reporte](docs/capturas/reporte.png) |
| **6. Corregir checadas.** Con **Editar** se agrega una checada olvidada (con nota) o se quita una. | ![Editar checadas](docs/capturas/editar.png) |
| **7. Resumen por empleado.** Días trabajados, faltas, ausencias, retardos, horas y horas extra del periodo. | ![Resumen](docs/capturas/resumen.png) |

Ejemplo: alguien trabaja de lunes a viernes de 9:00 a 14:00 y de 16:00 a 19:00, y los sábados de 9:00 a 15:00. Se crean dos horarios:

- **"Lunes a viernes":** entrada 09:00, sale a comer 14:00, regresa 16:00, salida 19:00.
- **"Sábado":** entrada 09:00, salida 15:00, sin comida.

Después se le asignan los dos a esa persona.

### Cómo se acomodan las checadas del día

- La 1ª checada del día siempre es la **entrada**, aunque llegue tarde.
- Las demás se asignan al momento del horario más cercano: **sale a comer**, **regresa** y **salida**. Si alguien olvida checar la comida, las demás no se recorren.
- Mientras el día está en curso, no se marca salida anticipada ni checadas incompletas.
- **Horas extra:** tiempo después de la hora de salida cuando pasa de la tolerancia, o todo lo trabajado en un día no laboral.
- **Checada manual:** el día lleva esa marca para que se note que se corrigió a mano.
- Si alguien checa dos veces en menos de 2 minutos, se cuenta una sola vez.
- **Falta:** día laboral ya pasado sin checadas. Si ese día tiene vacaciones, permiso, incapacidad o es festivo, aparece con ese nombre y no cuenta como falta. Hoy aparece como "Sin checar".
- **Retardo:** la entrada pasa de la tolerancia.

## Compilar desde el código

Requisitos: [Rust](https://rustup.rs) y Node.js. Node.js se usa para `rcedit`, que pone el ícono en el `.exe`.

```powershell
.\build.ps1   # pruebas + dist\RelojChecador.exe con ícono
```

## Notas técnicas

- `src/zk.rs` contiene el protocolo ZKTeco por TCP (puerto 4370): conexión, contraseña de comunicación, usuarios, checadas y hora. El único comando que escribe en el reloj es el ajuste de hora. El tiempo real usa `CMD_REG_EVENT` (500): el reloj avisa cada checada por una conexión que queda abierta.
- El CLK-960 (firmware 6.60) no informa cuántos registros tiene. Entrega las checadas en páginas: cada una tiene un bloque de huella seguido de registros de 22 bytes. Además manda como máximo 4096 bytes por lectura, así que el programa lee por partes hasta completar. También reconoce los formatos estándar de 40, 16 y 8 bytes.
- La ventana es Google Chrome en modo aplicación (`--app`, con perfil propio). Si no hay Chrome se usa Microsoft Edge (viene con Windows) y, si tampoco está, el navegador predeterminado.
- `src/main.rs` contiene el servidor web local (solo `127.0.0.1`), los datos en JSON, el cálculo del reporte y las notificaciones de Windows.
- `src/index.html` es la interfaz, en un solo archivo y sin dependencias externas.
- `BITACORA.md` es el historial de cambios.

## Limitaciones

- La página solo se puede abrir desde la misma computadora. La contraseña opcional se guarda en el archivo de datos local: evita curiosos, no protege contra alguien con acceso a los archivos de la computadora.
- Los turnos nocturnos que cruzan la medianoche no están soportados.
