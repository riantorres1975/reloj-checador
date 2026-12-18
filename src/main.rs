// Sin ventana negra en Windows: el servidor vive en segundo plano y la pantalla se abre en su propia ventana.
#![cfg_attr(windows, windows_subsystem = "windows")]
mod zk;

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Method, Response, Server};

const PUERTO_WEB: u16 = 8080;
const FMT: &str = "%Y-%m-%d %H:%M:%S";
const RESPALDOS: usize = 30;

#[derive(Serialize, Deserialize, Clone)]
struct Config {
    ip: String,
    puerto: u16,
    password: u32,
    /// Descarga automática cada N minutos (0 = apagado).
    #[serde(default = "quince")]
    auto_minutos: u64,
    #[serde(default = "si")]
    iniciar_con_windows: bool,
    /// Aviso de Windows si alguien no ha checado N minutos después de su entrada (0 = apagado).
    #[serde(default = "quince")]
    alerta_minutos: u64,
    /// Checadas que caben en el reloj (el CLK-960 no lo informa; 50 mil como el CLK-915 de Steren). Avisa al 80 %.
    #[serde(default = "cincuenta_mil")]
    capacidad_reloj: u64,
    /// Abrir el programa desde otros equipos de la red (celular). Requiere contraseña; cambia al reiniciar.
    #[serde(default)]
    acceso_red: bool,
    /// Inicio de registros "YYYY-MM-DD": antes de esta fecha no se calcula nada (ni faltas) para nadie.
    #[serde(default)]
    inicio: String,
}

fn cincuenta_mil() -> u64 {
    50_000
}

fn quince() -> u64 {
    15
}
fn si() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Config { ip: "192.168.68.101".into(), puerto: 4370, password: 0, auto_minutos: 15, iniciar_con_windows: true, alerta_minutos: 15, capacidad_reloj: 50_000, acceso_red: false, inicio: String::new() }
    }
}

/// Estado en memoria (no se guarda): para mostrar en la pantalla.
#[derive(Serialize, Default, Clone)]
struct Estado {
    /// Usuarios del reloj de la última lectura: leerlos deja al CLK-960 en "Procesando" ~1 min, así que solo se releen
    /// al arrancar, con "Descargar checadas" o si aparece una checada de alguien que no está aquí.
    #[serde(skip)]
    usuarios_reloj: Vec<zk::User>,
    /// Segundos Unix de la última descarga correcta (el navegador la muestra en hora local).
    ultima_sync: u64,
    ultimo_error: String,
    /// Conectado al reloj recibiendo checadas al momento.
    tiempo_real: bool,
    /// Checadas recibidas en tiempo real (las últimas), para el aviso en pantalla.
    #[serde(skip)]
    eventos: Vec<Value>,
    /// Última vez (segundos Unix) que la ventana, a la vista, pidió avisos: entonces no hace falta la notificación de Windows.
    #[serde(skip)]
    pantalla_visible: u64,
    #[serde(skip)]
    seq: u64,
    /// Checadas guardadas en el reloj en la última descarga (para el aviso de memoria llena).
    checadas_en_reloj: usize,
    /// Último aviso de Windows (segundos Unix): máximo uno cada 2 s.
    #[serde(skip)]
    ultimo_aviso: u64,
    /// Contraseñas incorrectas seguidas (frena la fuerza bruta).
    #[serde(skip)]
    fallos: u32,
    /// Tras 5 fallos: hasta cuándo (segundos Unix) se rechaza sin revisar la contraseña.
    #[serde(skip)]
    bloqueado_hasta: u64,
}

/// Contraseña guardada como "s2$sal$hash" (SHA-256 iterado con sal), nunca en texto.
// ponytail: SHA-256 iterado, no argon2; basta para una PC de oficina sin otra dependencia pesada.
fn hash_clave(clave: &str, sal: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::digest(format!("{sal}:{clave}").as_bytes()).to_vec();
    for _ in 0..20_000 {
        h = Sha256::digest(&h).to_vec();
    }
    format!("s2${sal}${}", h.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// Hash para guardar una contraseña nueva (vacía = sin contraseña).
fn nueva_clave(clave: &str) -> String {
    if clave.is_empty() {
        return String::new();
    }
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    hash_clave(clave, &format!("{:x}", nanos ^ ((std::process::id() as u128) << 64)))
}

/// ¿`dada` es la contraseña guardada? Sin contraseña siempre sí. Acepta el texto plano de versiones viejas.
fn clave_ok(guardada: &str, dada: &str) -> bool {
    if guardada.is_empty() {
        return true;
    }
    let calculada = match guardada.strip_prefix("s2$").and_then(|r| r.split_once('$')) {
        Some((sal, _)) => hash_clave(dada, sal),
        None => dada.to_string(),
    };
    // Comparación de tiempo constante.
    calculada.len() == guardada.len() && calculada.bytes().zip(guardada.bytes()).fold(0, |a, (x, y)| a | (x ^ y)) == 0
}

/// Solo la propia pantalla del programa: bloquea páginas web ajenas (CSRF) y el DNS rebinding.
/// `Host` debe ser este equipo, `Origin` (si viene) también, y el encabezado propio `X-Clave` debe venir:
/// un encabezado propio obliga al navegador a preguntar antes (preflight), y aquí no se le responde.
/// Con `red` (acceso desde el celular) también se acepta una IP privada como `Host`, pero nunca un nombre
/// de dominio: el DNS rebinding necesita un dominio, así que solo IPs (y "localhost") lo bloquean.
fn peticion_local(host: Option<&str>, origen: Option<&str>, con_x_clave: bool, puerto: u16, red: bool) -> bool {
    let valido = |h: &str| {
        h.rsplit_once(':').is_some_and(|(nombre, p)| {
            p == puerto.to_string()
                && (nombre == "localhost" || nombre.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback() || red && ip.is_private()))
        })
    };
    con_x_clave && host.is_some_and(valido) && origen.is_none_or(|o| host.is_some_and(|h| o.strip_prefix("http://") == Some(h)))
}

/// IP de esta PC en la red del reloj (para mostrar la dirección que se abre desde el celular).
fn ip_local(ip_reloj: &str) -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect((ip_reloj.trim(), 4370)).ok()?; // UDP: no manda nada, solo elige la interfaz
    s.local_addr().ok().map(|a| a.ip())
}

/// Vuelve a abrir el programa (oculto) en 2 s y termina este. Para actualizar o cambiar el acceso de red.
fn reiniciar() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = comando("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep 2; Start-Process -FilePath $env:RC_EXE -ArgumentList '--oculto' -WorkingDirectory $env:RC_DIR"])
            .env("RC_EXE", &exe)
            .env("RC_DIR", carpeta())
            .spawn();
    }
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(500));
        std::process::exit(0);
    });
}

const REPO: &str = "riantorres1975/reloj-checador";

fn version(v: &str) -> (u32, u32, u32) {
    let mut n = v.trim_start_matches('v').split('.').map(|x| x.parse().unwrap_or(0));
    (n.next().unwrap_or(0), n.next().unwrap_or(0), n.next().unwrap_or(0))
}

/// Última versión publicada en GitHub (con PowerShell: sin agregar un cliente HTTPS al programa).
fn ultima_version() -> Result<Value, String> {
    let script = format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; [Net.ServicePointManager]::SecurityProtocol='Tls12';
        $r=Invoke-RestMethod -UseBasicParsing -TimeoutSec 20 -Headers @{{'User-Agent'='RelojChecador'}} 'https://api.github.com/repos/{REPO}/releases/latest';
        [pscustomobject]@{{tag=$r.tag_name; notas=$r.body; url=$r.html_url; exe=($r.assets|?{{$_.name -eq 'RelojChecador.exe'}}).browser_download_url}}|ConvertTo-Json -Compress"
    );
    let out = comando("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).output().map_err(|e| e.to_string())?;
    let r: Value = serde_json::from_slice(&out.stdout).map_err(|_| "No se pudo consultar GitHub (¿hay internet?)".to_string())?;
    let nueva = r["tag"].as_str().unwrap_or("").trim_start_matches('v').to_string();
    let actual = env!("CARGO_PKG_VERSION");
    Ok(json!({ "actual": actual, "nueva": nueva, "hay_nueva": version(&nueva) > version(actual),
               "notas": r["notas"], "url": r["url"], "exe": r["exe"] }))
}

/// Descarga la versión nueva de GitHub, reemplaza el .exe (Windows deja renombrar el que está corriendo) y reinicia.
// ponytail: si la versión nueva no arrancara, queda RelojChecador.viejo.exe hasta el siguiente arranque bueno; sin vuelta atrás automática.
fn actualizar(compartido: &Compartido) -> Result<Value, String> {
    let v = ultima_version()?;
    if v["hay_nueva"] != json!(true) {
        return Err("Ya tienes la versión más reciente".into());
    }
    let url = v["exe"].as_str().unwrap_or("");
    if !url.starts_with(&format!("https://github.com/{REPO}/releases/download/")) {
        return Err("La versión nueva no trae el programa para descargar".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (nuevo, viejo) = (exe.with_extension("nuevo.exe"), exe.with_extension("viejo.exe"));
    let ok = comando("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "[Net.ServicePointManager]::SecurityProtocol='Tls12'; Invoke-WebRequest -UseBasicParsing -TimeoutSec 120 -Uri $env:RC_URL -OutFile $env:RC_DESTINO"])
        .env("RC_URL", url)
        .env("RC_DESTINO", &nuevo)
        .status()
        .is_ok_and(|s| s.success());
    let bytes = std::fs::read(&nuevo).unwrap_or_default();
    if !ok || bytes.len() < 100_000 || !bytes.starts_with(b"MZ") {
        let _ = std::fs::remove_file(&nuevo);
        return Err("No se pudo descargar la versión nueva".into());
    }
    let _ = std::fs::remove_file(&viejo);
    std::fs::rename(&exe, &viejo).map_err(|e| format!("No se pudo reemplazar el programa: {e}"))?;
    if let Err(e) = std::fs::rename(&nuevo, &exe) {
        let _ = std::fs::rename(&viejo, &exe);
        return Err(format!("No se pudo reemplazar el programa: {e}"));
    }
    {
        let mut db = bloquear(compartido);
        registrar(&mut db, "Programa", format!("Actualizado de la versión {} a la {}", v["actual"].as_str().unwrap_or(""), v["nueva"].as_str().unwrap_or("")));
        let _ = guardar(&db);
    }
    reiniciar();
    Ok(json!({ "ok": true, "version": v["nueva"] }))
}

fn ahora_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Fecha y hora local de la computadora.
#[cfg(windows)]
fn ahora_local() -> Option<NaiveDateTime> {
    #[repr(C)]
    struct SystemTime16([u16; 8]); // año, mes, día de la semana, día, hora, min, seg, ms
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(t: *mut SystemTime16);
    }
    let mut t = SystemTime16([0; 8]);
    unsafe { GetLocalTime(&mut t) };
    let [a, m, _, d, h, mi, s, _] = t.0;
    NaiveDate::from_ymd_opt(a as i32, m as u32, d as u32)?.and_hms_opt(h as u32, mi as u32, s as u32)
}

#[cfg(not(windows))]
fn ahora_local() -> Option<NaiveDateTime> {
    None
}

#[derive(Serialize, Deserialize, Clone)]
struct Horario {
    id: u32,
    nombre: String,
    entrada: String,
    salida: String,
    /// Vacío = sin horario de comida.
    #[serde(default)]
    comida_salida: String,
    #[serde(default)]
    comida_entrada: String,
    #[serde(default)]
    tolerancia: i64,
    /// 1 = lunes ... 7 = domingo
    dias: Vec<u32>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Empleado {
    id: String,
    nombre: String,
    /// Un horario por grupo de días (ej. "Lun-Vie" y "Sábado"); se usa el que incluye el día.
    #[serde(default)]
    horarios: Vec<u32>,
    /// Formato anterior (un solo horario); se lee para no perder datos viejos.
    #[serde(default, skip_serializing)]
    horario: Option<u32>,
    /// Ausencias: vacaciones, permisos e incapacidades (fechas "YYYY-MM-DD", ambos días incluidos).
    /// Se llama `vacaciones` por compatibilidad con los datos de la versión 1.2.
    #[serde(default)]
    vacaciones: Vec<Vacacion>,
    /// Fecha de ingreso "YYYY-MM-DD" (para los días de vacaciones por ley); vacía = no se calcula.
    #[serde(default)]
    ingreso: String,
    /// Sueldo por hora (para el pago de horas extra en la nómina); 0 = no se calcula.
    #[serde(default)]
    sueldo_hora: f64,
    /// Área o puesto (ej. "Cocina", "Ventas"); libre, vacío = sin área.
    #[serde(default)]
    area: String,
    /// Fecha de baja "YYYY-MM-DD" (último día trabajado); vacía = activo. Se conserva su historial.
    #[serde(default)]
    baja: String,
}

const TIPOS_AUSENCIA: [&str; 3] = ["Vacaciones", "Permiso", "Incapacidad"];

#[derive(Serialize, Deserialize, Clone)]
struct Vacacion {
    desde: String,
    hasta: String,
    /// "Vacaciones", "Permiso" o "Incapacidad".
    #[serde(default = "tipo_vacaciones")]
    tipo: String,
    #[serde(default)]
    nota: String,
}

fn tipo_vacaciones() -> String {
    "Vacaciones".into()
}

#[derive(Serialize, Deserialize, Clone)]
struct Festivo {
    fecha: String,
    nombre: String,
}

impl Empleado {
    /// Tipo de ausencia (vacaciones, permiso, incapacidad) que cubre la fecha, si hay.
    fn ausencia(&self, fecha: NaiveDate) -> Option<&str> {
        let f = fecha.to_string(); // "YYYY-MM-DD" se compara bien como texto
        self.vacaciones.iter().find(|v| v.desde <= f && f <= v.hasta).map(|v| v.tipo.as_str())
    }

    fn horario_del_dia<'a>(&self, todos: &'a [Horario], fecha: NaiveDate) -> Option<&'a Horario> {
        let dia = fecha.weekday().number_from_monday();
        let mios: Vec<&Horario> = self.horarios.iter().chain(&self.horario).filter_map(|id| todos.iter().find(|h| h.id == *id)).collect();
        // Sin horario ese día: se usa el primero para marcar "Día no laboral" si checó.
        mios.iter().find(|h| h.dias.contains(&dia)).or(mios.first()).copied()
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Db {
    #[serde(default)]
    config: Config,
    #[serde(default)]
    horarios: Vec<Horario>,
    #[serde(default)]
    empleados: Vec<Empleado>,
    /// (id empleado, "YYYY-MM-DD HH:MM:SS")
    #[serde(default)]
    checadas: BTreeSet<(String, String)>,
    /// Días festivos: nadie tiene falta ese día.
    #[serde(default)]
    festivos: Vec<Festivo>,
    /// Checadas agregadas a mano: (id empleado, "YYYY-MM-DD HH:MM:SS", nota).
    #[serde(default)]
    manuales: BTreeSet<(String, String, String)>,
    /// Checadas del reloj que se quitaron a mano (se ignoran aunque se vuelvan a descargar).
    #[serde(default)]
    ignoradas: BTreeSet<(String, String)>,
    /// Contraseña para abrir el programa (vacía = sin contraseña).
    // ponytail: plain text in the local data file; it keeps out curious users, not someone with access to the PC's files.
    #[serde(default)]
    clave: String,
    /// Historial de cambios hechos a mano (checadas, empleados, horarios, configuración...), del más viejo al más nuevo.
    #[serde(default)]
    historial: Vec<Cambio>,
    #[serde(skip)]
    estado: Estado,
}

#[derive(Serialize, Deserialize, Clone)]
struct Cambio {
    /// "YYYY-MM-DD HH:MM:SS" hora local de la PC.
    fecha: String,
    /// Checadas, Empleados, Horarios, Festivos, Configuración, Contraseña, Reloj, Programa.
    tipo: String,
    detalle: String,
}

/// Se conservan los últimos HISTORIAL cambios.
const HISTORIAL: usize = 5000;

fn registrar(db: &mut Db, tipo: &str, detalle: String) {
    let fecha = ahora_local().map(|t| t.format(FMT).to_string()).unwrap_or_default();
    db.historial.push(Cambio { fecha, tipo: tipo.into(), detalle });
    let sobran = db.historial.len().saturating_sub(HISTORIAL);
    db.historial.drain(..sobran);
}

/// Qué campos cambiaron entre dos versiones de lo mismo (empleado, horario, configuración).
fn campos_cambiados(antes: &impl Serialize, despues: &impl Serialize) -> Vec<String> {
    let (a, b) = (serde_json::to_value(antes).unwrap_or_default(), serde_json::to_value(despues).unwrap_or_default());
    let nombre = |k: &str| match k {
        "area" => "área", "vacaciones" => "ausencias", "ingreso" => "fecha de ingreso", "sueldo_hora" => "sueldo por hora",
        "comida_salida" => "salida a comer", "comida_entrada" => "regreso de comida", "dias" => "días",
        "auto_minutos" => "descarga automática", "alerta_minutos" => "aviso de no llegada", "iniciar_con_windows" => "iniciar con Windows",
        "password" => "contraseña de comunicación", "capacidad_reloj" => "capacidad del reloj", "acceso_red" => "acceso desde la red", "inicio" => "inicio de registros",
        otro => otro,
    }.to_string();
    a.as_object().map_or(vec![], |o| o.iter().filter(|(k, v)| b.get(k.as_str()) != Some(*v)).map(|(k, _)| nombre(k)).collect())
}

/// Resume en el historial lo que cambió al guardar (empleados, horarios, festivos, configuración).
fn registrar_guardado(db: &mut Db, antes: (&Config, &[Horario], &[Empleado], &[Festivo])) {
    let mut cambios: Vec<(&str, String)> = vec![];
    let quien = |e: &Empleado| format!("{} (ID {})", e.nombre, e.id);
    for e in &db.empleados {
        match antes.2.iter().find(|x| x.id == e.id) {
            None => cambios.push(("Empleados", format!("Empleado agregado: {}", quien(e)))),
            Some(x) => {
                if x.baja != e.baja {
                    cambios.push(("Empleados", if e.baja.is_empty() { format!("Reactivado: {}", quien(e)) } else { format!("Baja: {} desde {}", quien(e), e.baja) }));
                }
                let c: Vec<String> = campos_cambiados(x, e).into_iter().filter(|c| c != "baja").collect();
                if !c.is_empty() {
                    cambios.push(("Empleados", format!("{}: cambió {}", quien(e), c.join(", "))));
                }
            }
        }
    }
    for x in antes.2.iter().filter(|x| !db.empleados.iter().any(|e| e.id == x.id)) {
        cambios.push(("Empleados", format!("Empleado eliminado: {}", quien(x))));
    }
    for h in &db.horarios {
        match antes.1.iter().find(|x| x.id == h.id) {
            None => cambios.push(("Horarios", format!("Horario agregado: {}", h.nombre))),
            Some(x) => {
                let c = campos_cambiados(x, h);
                if !c.is_empty() {
                    cambios.push(("Horarios", format!("Horario {}: cambió {}", h.nombre, c.join(", "))));
                }
            }
        }
    }
    for x in antes.1.iter().filter(|x| !db.horarios.iter().any(|h| h.id == x.id)) {
        cambios.push(("Horarios", format!("Horario eliminado: {}", x.nombre)));
    }
    for f in db.festivos.iter().filter(|f| !antes.3.iter().any(|x| x.fecha == f.fecha && x.nombre == f.nombre)) {
        cambios.push(("Festivos", format!("Festivo agregado: {} {}", f.fecha, f.nombre)));
    }
    for x in antes.3.iter().filter(|x| !db.festivos.iter().any(|f| f.fecha == x.fecha && f.nombre == x.nombre)) {
        cambios.push(("Festivos", format!("Festivo quitado: {} {}", x.fecha, x.nombre)));
    }
    let c = campos_cambiados(antes.0, &db.config);
    if !c.is_empty() {
        cambios.push(("Configuración", format!("Cambió {}", c.join(", "))));
    }
    for (tipo, detalle) in cambios {
        registrar(db, tipo, detalle);
    }
}

fn carpeta() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default()
}

fn ruta_db() -> PathBuf {
    carpeta().join("checador.json")
}

fn leer_db(p: &std::path::Path) -> Option<Db> {
    // Notepad/PowerShell may save with a UTF-8 BOM, which serde rejects.
    serde_json::from_str(std::fs::read_to_string(p).ok()?.trim_start_matches('\u{feff}')).ok()
}

/// Respaldos diarios, del más nuevo al más viejo.
fn respaldos() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(carpeta().join("respaldos"))
        .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "json")).collect())
        .unwrap_or_default();
    v.sort();
    v.reverse();
    v
}

fn cargar() -> Db {
    let p = ruta_db();
    let mut db = if !p.exists() {
        Db::default()
    } else if let Some(db) = leer_db(&p) {
        db
    } else {
        // Archivo dañado: se aparta (no se borra) y se usa el respaldo más reciente.
        let _ = std::fs::rename(&p, p.with_extension(format!("danado-{}.json", ahora_unix())));
        let mut db = respaldos().iter().find_map(|r| leer_db(r)).unwrap_or_default();
        db.estado.ultimo_error = "checador.json estaba dañado; se recuperó el último respaldo".into();
        db
    };
    // Formato anterior: un solo `horario` -> lista `horarios`.
    for e in &mut db.empleados {
        e.horarios.extend(e.horario.take());
    }
    db
}

fn guardar(db: &Db) -> Result<(), String> {
    // Write-then-rename so a crash never leaves a half-written file.
    let p = ruta_db();
    let tmp = p.with_extension("tmp");
    let datos = serde_json::to_vec_pretty(db).unwrap();
    std::fs::write(&tmp, &datos).map_err(|e| e.to_string())?;
    // Un respaldo por día (fecha UTC) con los datos como estaban ANTES del primer cambio del día:
    // si algo se borra por error, el respaldo de hoy todavía lo tiene. Se conservan los últimos RESPALDOS.
    let hoy = chrono::DateTime::from_timestamp(ahora_unix() as i64, 0).map_or(String::new(), |d| d.date_naive().to_string());
    let dir = carpeta().join("respaldos");
    let respaldo = dir.join(format!("checador-{hoy}.json"));
    if !respaldo.exists() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = if p.exists() { std::fs::copy(&p, &respaldo).map(|_| ()) } else { std::fs::write(&respaldo, &datos) };
    }
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    for viejo in respaldos().iter().skip(RESPALDOS) {
        let _ = std::fs::remove_file(viejo);
    }
    Ok(())
}

fn hora(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()
}

fn hm(t: NaiveDateTime) -> String {
    t.format("%H:%M").to_string()
}

fn min(d: Duration) -> i64 {
    d.num_minutes()
}

#[derive(Serialize, Default, Debug)]
struct Fila {
    empleado: String,
    nombre: String,
    fecha: String,
    entrada: String,
    salida_comida: String,
    regreso_comida: String,
    salida: String,
    horas: String,
    retardo: i64,
    /// Minutos trabajados después de la hora de salida (o todo, en día no laboral).
    extra: i64,
    incidencias: String,
    /// Checadas del día: ("HH:MM:SS", es manual).
    checadas: Vec<(String, bool)>,
    /// Horario esperado del día (entrada, [salida a comer, regreso,] salida) "HH:MM"; vacío si no es laboral.
    horario: Vec<String>,
}

/// Momentos del horario de un día: entrada, (salida a comer, regreso de comida,) salida.
fn momentos(fecha: NaiveDate, h: Option<&Horario>) -> Option<Vec<NaiveDateTime>> {
    let h = h?;
    let mut v = vec![hora(&h.entrada)?];
    if let (Some(a), Some(b)) = (hora(&h.comida_salida), hora(&h.comida_entrada)) {
        v.extend([a, b]);
    }
    v.push(hora(&h.salida)?);
    Some(v.into_iter().map(|t| fecha.and_time(t)).collect())
}

/// Para cada momento del horario, qué checada le toca (índice en `c`, ordenadas). La primera checada
/// siempre es la entrada (aunque llegue tarde); las demás van, respetando el orden, a la combinación más
/// cercana a las horas del horario. Sin horario: primera = entrada, última = salida.
// ponytail: brute force over ordered subsets; fine for one day's punches (capped at 12) and 2-4 moments.
fn asignar(fecha: NaiveDate, c: &[NaiveDateTime], h: Option<&Horario>) -> Vec<Option<usize>> {
    let Some(m) = momentos(fecha, h) else {
        return vec![Some(0), (c.len() >= 2).then(|| c.len() - 1)];
    };
    let n = c.len().min(12);
    let k = n.min(m.len());
    let sub = |n: usize| (0u32..1 << n).filter(move |x| x.count_ones() as usize == k).map(move |x| (0..n).filter(|i| x >> i & 1 == 1).collect::<Vec<_>>());
    let mut mejor = (i64::MAX, vec![None; m.len()]);
    for pc in sub(n).filter(|v| v.first() == Some(&0)) {
        for pm in sub(m.len()).filter(|v| v.first() == Some(&0)) {
            let costo: i64 = pc.iter().zip(&pm).map(|(&i, &j)| (c[i] - m[j]).num_seconds().abs()).sum();
            if costo < mejor.0 {
                let mut v = vec![None; m.len()];
                for (&i, &j) in pc.iter().zip(&pm) {
                    v[j] = Some(i);
                }
                mejor = (costo, v);
            }
        }
    }
    mejor.1
}

/// One report row for an employee on a day. `p` = that day's punches, sorted.
// ponytail: punches are assigned by order on the same calendar day; night shifts that cross midnight need pairing logic.
/// `ausencia`: vacaciones, permiso, incapacidad o festivo de ese día (cubre la falta).
fn calcular_dia(fecha: NaiveDate, p: &[NaiveDateTime], h: Option<&Horario>, hoy: NaiveDate, ausencia: Option<&str>) -> Option<Fila> {
    // Drop double-taps (same person checking twice within 2 minutes).
    let mut c: Vec<NaiveDateTime> = vec![];
    for &t in p {
        if c.last().map_or(true, |&u| t - u >= Duration::minutes(2)) {
            c.push(t);
        }
    }
    let laboral = h.map_or(false, |h| h.dias.contains(&fecha.weekday().number_from_monday()));
    let mut f = Fila { fecha: fecha.to_string(), ..Default::default() };
    if laboral {
        f.horario = momentos(fecha, h).unwrap_or_default().into_iter().map(hm).collect();
    }
    let mut inc: Vec<String> = vec![];

    if c.is_empty() {
        f.incidencias = match ausencia {
            Some(a) if laboral => a.into(),
            _ if laboral && fecha < hoy => "Falta".into(),
            _ if laboral && fecha == hoy => "Sin checar".into(),
            _ => return None,
        };
        return Some(f);
    }
    if h.is_some() && !laboral {
        inc.push("Día no laboral".into());
    }

    let con_comida = h.map_or(false, |h| hora(&h.comida_salida).is_some() && hora(&h.comida_entrada).is_some());
    // Cada checada va al momento del horario más cercano: así, si alguien olvida una, las demás no se recorren.
    let a = asignar(fecha, &c, h);
    let en = |i: usize| a.get(i).copied().flatten().map(|k| c[k]);
    let (ent, sc, rc, sal) = if con_comida { (en(0), en(1), en(2), en(3)) } else { (en(0), None, None, en(1)) };
    let usadas: Vec<NaiveDateTime> = a.iter().flatten().map(|&k| c[k]).collect();
    let (primera, ultima) = (usadas[0], *usadas.last().unwrap());
    f.entrada = ent.map(hm).unwrap_or_default();
    f.salida_comida = sc.map(hm).unwrap_or_default();
    f.regreso_comida = rc.map(hm).unwrap_or_default();
    f.salida = sal.map(hm).unwrap_or_default();
    let mut comida = Duration::zero();
    if let (Some(x), Some(y)) = (sc, rc) {
        comida = y - x;
    } else if con_comida {
        // No checó la comida: se descuenta la comida del horario.
        // Solo si estuvo antes y después de la comida (no en una jornada cortada).
        let h = h.unwrap();
        let (cs, ce) = (fecha.and_time(hora(&h.comida_salida).unwrap()), fecha.and_time(hora(&h.comida_entrada).unwrap()));
        if primera <= cs && ultima >= ce {
            comida = ce - cs;
        }
    }
    // Hoy, sin salida todavía: el día sigue en curso, no está incompleto.
    let en_curso = fecha == hoy && sal.is_none();
    if usadas.len() < a.len() && !en_curso {
        inc.push("Checadas incompletas".into());
    }
    if c.len() > usadas.len() {
        inc.push(format!("{} checadas extra", c.len() - usadas.len()));
    }
    if usadas.len() >= 2 {
        let t = (ultima - primera - comida).max(Duration::zero());
        f.horas = format!("{}:{:02}", t.num_hours(), t.num_minutes() % 60);
        if h.is_some() && !laboral {
            f.extra = t.num_minutes();
        }
    }

    if let (Some(h), true) = (h, laboral) {
        if let (Some(e), Some(x)) = (hora(&h.entrada), ent) {
            let tarde = min(x - fecha.and_time(e));
            if tarde > h.tolerancia {
                f.retardo = tarde;
                inc.push(format!("Retardo {tarde} min"));
            }
        }
        if let (Some(s), Some(x)) = (hora(&h.salida), sal) {
            let antes = min(fecha.and_time(s) - x);
            if antes > 0 {
                inc.push(format!("Salida anticipada {antes} min"));
            }
            // Horas extra: solo si pasa de la tolerancia (salir 5 min tarde no cuenta).
            if -antes > h.tolerancia {
                f.extra = -antes;
                inc.push(format!("Horas extra {}:{:02}", -antes / 60, -antes % 60));
            }
        }
        if let (Some(a), Some(b), true) = (hora(&h.comida_salida), hora(&h.comida_entrada), sc.is_some() && rc.is_some()) {
            let exceso = min(comida - (b - a));
            if exceso > h.tolerancia {
                inc.push(format!("Comida excedida {exceso} min"));
            }
        }
    }
    f.incidencias = inc.join(", ");
    Some(f)
}

/// Checadas de un empleado en un día: las del reloj (menos las quitadas) más las manuales.
fn checadas_del_dia(db: &Db, id: &str, d: NaiveDate) -> Vec<(NaiveDateTime, bool)> {
    let dia = d.to_string();
    let (a, b) = ((id.to_string(), dia.clone()), (id.to_string(), format!("{dia} 99")));
    let reloj = db.checadas.range(a.clone()..b.clone()).filter(|k| !db.ignoradas.contains(*k)).map(|(_, t)| (t, false));
    let manual = db.manuales.range((a.0, a.1, String::new())..(b.0, b.1, String::new())).map(|(_, t, _)| (t, true));
    let mut v: Vec<(NaiveDateTime, bool)> = reloj.chain(manual).filter_map(|(t, m)| Some((NaiveDateTime::parse_from_str(t, FMT).ok()?, m))).collect();
    v.sort();
    v
}

fn dia(db: &Db, e: &Empleado, d: NaiveDate, hoy: NaiveDate) -> Option<Fila> {
    // Dado de baja: sin filas después de su último día (las de antes se conservan).
    // Antes del inicio de registros: nada (los días previos al arranque no cuentan como falta).
    if NaiveDate::parse_from_str(&e.baja, "%Y-%m-%d").is_ok_and(|b| d > b)
        || NaiveDate::parse_from_str(&db.config.inicio, "%Y-%m-%d").is_ok_and(|i| d < i)
    {
        return None;
    }
    let p = checadas_del_dia(db, &e.id, d);
    let tiempos: Vec<NaiveDateTime> = p.iter().map(|x| x.0).collect();
    let fecha = d.to_string();
    let festivo = db.festivos.iter().find(|f| f.fecha == fecha).map(|f| format!("Festivo: {}", f.nombre));
    let mut f = calcular_dia(d, &tiempos, e.horario_del_dia(&db.horarios, d), hoy, e.ausencia(d).or(festivo.as_deref()))?;
    f.empleado = e.id.clone();
    f.nombre = e.nombre.clone();
    f.checadas = p.iter().map(|(t, m)| (t.format("%H:%M:%S").to_string(), *m)).collect();
    if p.iter().any(|x| x.1) {
        f.incidencias = [f.incidencias.as_str(), "Checada manual"].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(", ");
    }
    Some(f)
}

fn reporte(db: &Db, desde: NaiveDate, hasta: NaiveDate, hoy: NaiveDate) -> Vec<Fila> {
    let mut filas = vec![];
    for e in &db.empleados {
        let mut d = desde;
        while d <= hasta {
            filas.extend(dia(db, e, d, hoy));
            d += Duration::days(1);
        }
    }
    filas
}

/// Días de vacaciones por año de servicio cumplido (Ley Federal del Trabajo, reforma 2023).
fn dias_por_ley(anios: i32) -> i64 {
    match anios {
        ..=0 => 0,
        1..=5 => 10 + 2 * anios as i64,
        _ => 22 + 2 * ((anios as i64 - 6) / 5),
    }
}

/// Saldo de vacaciones del año de servicio en curso: derecho por ley menos días laborales tomados.
fn saldo_vacaciones(db: &Db, e: &Empleado, hoy: NaiveDate) -> Option<Value> {
    let ingreso = NaiveDate::parse_from_str(&e.ingreso, "%Y-%m-%d").ok()?;
    let mut anios = hoy.year() - ingreso.year();
    let aniversario = |a: i32| ingreso.with_year(ingreso.year() + a).or_else(|| ingreso.with_day(28)?.with_year(ingreso.year() + a));
    if aniversario(anios)? > hoy {
        anios -= 1;
    }
    let (desde, hasta) = (aniversario(anios.max(0))?, aniversario(anios.max(0) + 1)? - Duration::days(1));
    // Días tomados: días laborales del horario dentro de periodos de "Vacaciones" en este año de servicio.
    let mut tomados = 0;
    let mut d = desde;
    while d <= hasta {
        let laboral = e.horario_del_dia(&db.horarios, d).is_some_and(|h| h.dias.contains(&d.weekday().number_from_monday()));
        if laboral && e.ausencia(d) == Some("Vacaciones") {
            tomados += 1;
        }
        d += Duration::days(1);
    }
    let derecho = dias_por_ley(anios);
    Some(json!({
        "empleado": e.id, "nombre": e.nombre, "ingreso": e.ingreso, "anios": anios.max(0),
        "periodo_desde": desde.to_string(), "periodo_hasta": hasta.to_string(),
        "derecho": derecho, "tomados": tomados, "restantes": derecho - tomados,
        "siguiente": dias_por_ley(anios.max(0) + 1), "siguiente_fecha": (hasta + Duration::days(1)).to_string(),
    }))
}

/// Nómina del periodo: horas normales y extra por empleado. Extra (LFT art. 67-68): las primeras
/// 9 horas extra de cada semana se pagan dobles y las que pasen, triples.
fn nomina(db: &Db, desde: NaiveDate, hasta: NaiveDate, hoy: NaiveDate) -> Vec<Value> {
    let mut v = vec![];
    for e in &db.empleados {
        let (mut dias, mut total, mut extra, mut dobles, mut triples) = (0, 0i64, 0i64, 0i64, 0i64);
        let mut semana = (0, 0i64); // (semana ISO, extra acumulada en ella)
        let mut d = desde;
        while d <= hasta {
            if let Some(f) = dia(db, e, d, hoy) {
                let min = f.horas.split_once(':').and_then(|(h, m)| Some(h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?)).unwrap_or(0);
                if min > 0 {
                    dias += 1;
                }
                total += min;
                extra += f.extra;
                let s = d.iso_week().week();
                if semana.0 != s {
                    semana = (s, 0);
                }
                let doble = f.extra.min((9 * 60 - semana.1).max(0));
                dobles += doble;
                triples += f.extra - doble;
                semana.1 += f.extra;
            }
            d += Duration::days(1);
        }
        let pago = e.sueldo_hora * (dobles as f64 * 2.0 + triples as f64 * 3.0) / 60.0;
        v.push(json!({
            "empleado": e.id, "nombre": e.nombre, "dias": dias, "minutos_normales": total - extra, "minutos_extra": extra,
            "minutos_dobles": dobles, "minutos_triples": triples, "sueldo_hora": e.sueldo_hora,
            "pago_extra": (pago * 100.0).round() / 100.0,
        }));
    }
    v
}

/// Qué fue la checada según su lugar en el día (entrada, comida, salida).
fn evento(db: &Db, id: &str, t: NaiveDateTime, nueva: bool) -> Value {
    let e = db.empleados.iter().find(|e| e.id == id);
    let nombre = e.map_or(format!("Empleado {id}"), |e| e.nombre.clone());
    let f = e.and_then(|e| dia(db, e, t.date(), t.date()));
    let h = e.and_then(|e| e.horario_del_dia(&db.horarios, t.date()));
    // Checadas del día hasta esta (sin dobles de menos de 2 min), asignadas igual que en el reporte.
    let mut c: Vec<NaiveDateTime> = vec![];
    for (x, _) in checadas_del_dia(db, id, t.date()) {
        if x <= t && c.last().map_or(true, |&u| x - u >= Duration::minutes(2)) {
            c.push(x);
        }
    }
    let repetida = !nueva || c.last() != Some(&t);
    let a = asignar(t.date(), &c, h);
    let nombres: &[&str] = if a.len() == 4 { &["Entrada", "Salida a comer", "Regreso de comida", "Salida"] } else { &["Entrada", "Salida"] };
    let lugar = a.iter().position(|x| *x == Some(c.len() - 1));
    let tipo = match (repetida, lugar) {
        (true, _) => "Checada repetida",
        (_, Some(j)) => nombres[j],
        _ => "Checada extra",
    };
    json!({
        "empleado": id, "nombre": nombre, "hora": t.format(FMT).to_string(), "tipo": tipo,
        "incidencias": f.map(|f| f.incidencias).unwrap_or_default(),
    })
}

type Compartido = Arc<Mutex<Db>>;

fn bloquear(db: &Compartido) -> std::sync::MutexGuard<'_, Db> {
    db.lock().unwrap_or_else(|e| e.into_inner())
}

fn conectar(db: &Compartido) -> Result<zk::Zk, String> {
    let c = bloquear(db).config.clone();
    zk::Zk::connect(&c.ip, c.puerto, c.password)
}

/// Descarga del reloj sin bloquear la pantalla (la red puede tardar segundos) y luego guarda.
fn sincronizar(db: &Compartido, releer_usuarios: bool) -> Result<Value, String> {
    let guardados = bloquear(db).estado.usuarios_reloj.clone();
    let leido = conectar(db).and_then(|mut zk| {
        let (count, d) = zk.attendance_raw()?;
        let usuarios = if releer_usuarios || guardados.is_empty() || !zk::conocidos(&d, &guardados) { zk.users()? } else { guardados };
        let registros = zk::parse_attendance(&d, count, &usuarios)?;
        Ok((usuarios, registros))
    });
    let mut db = bloquear(db);
    let (usuarios, registros) = leido.inspect_err(|e| db.estado.ultimo_error = e.clone())?;
    db.estado.usuarios_reloj = usuarios.clone();
    db.estado.checadas_en_reloj = registros.len();
    let r = combinar(&mut db, usuarios, registros);
    if r.is_ok() {
        (db.estado.ultima_sync, db.estado.ultimo_error) = (ahora_unix(), String::new());
    }
    r
}

fn combinar(db: &mut Db, usuarios: Vec<zk::User>, registros: Vec<(String, NaiveDateTime)>) -> Result<Value, String> {
    let mut nuevos_emp = 0;
    for u in usuarios {
        if !db.empleados.iter().any(|e| e.id == u.user_id) {
            let nombre = if u.name.is_empty() { format!("Empleado {}", u.user_id) } else { u.name };
            registrar(db, "Empleados", format!("Empleado nuevo desde el reloj: {nombre} (ID {})", u.user_id));
            db.empleados.push(Empleado { id: u.user_id, nombre, horarios: vec![], horario: None, vacaciones: vec![], ingreso: String::new(), sueldo_hora: 0.0, area: String::new(), baja: String::new() });
            nuevos_emp += 1;
        }
    }
    let antes = db.checadas.len();
    let ahora = ahora_local();
    for (id, t) in &registros {
        let nueva = db.checadas.insert((id.clone(), t.format(FMT).to_string()));
        // Checada de hace poco que el tiempo real no alcanzó (p. ej. al reconectar): aviso igual, en pantalla y en Windows.
        if nueva && ahora.is_some_and(|a| *t <= a && a - *t <= Duration::minutes(20)) {
            avisar_checada(db, id, *t, true);
        }
    }
    guardar(db)?;
    Ok(json!({ "empleados_nuevos": nuevos_emp, "checadas_leidas": registros.len(), "checadas_nuevas": db.checadas.len() - antes }))
}

fn query(url: &str, k: &str) -> Option<String> {
    url.split_once('?')?.1.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=').map(String::from))
}

fn manejar(compartido: &Compartido, metodo: &Method, url: &str, cuerpo: &str) -> Result<Value, String> {
    let ruta = url.split('?').next().unwrap_or("");
    // Rutas que hablan con el reloj: sin tener tomados los datos mientras esperan la red.
    match (metodo, ruta) {
        (Method::Post, "/api/sincronizar") => return sincronizar(compartido, true),
        (Method::Get, "/api/hora_reloj") => {
            let t = conectar(compartido)?.time()?;
            return Ok(json!({ "hora": t.format(FMT).to_string() }));
        }
        (Method::Get, "/api/info_reloj") => {
            // Solo lectura: prueba la conexión, la hora del reloj y quién está registrado en él.
            let inicio = std::time::Instant::now();
            let mut zk = conectar(compartido)?;
            let ms = inicio.elapsed().as_millis() as u64;
            let hora = zk.time()?;
            let guardados = bloquear(compartido).estado.usuarios_reloj.clone();
            let lista = if guardados.is_empty() { zk.users()? } else { guardados };
            bloquear(compartido).estado.usuarios_reloj = lista.clone();
            let usuarios: Vec<Value> = lista.into_iter().map(|u| json!({ "id": u.user_id, "nombre": u.name })).collect();
            return Ok(json!({ "ms": ms, "hora": hora.format(FMT).to_string(), "usuarios": usuarios }));
        }
        (Method::Get, "/api/actualizacion") => return ultima_version(),
        (Method::Post, "/api/actualizar") => return actualizar(compartido),
        (Method::Post, "/api/abrir_carpeta") => {
            std::process::Command::new("explorer").arg(carpeta()).spawn().map_err(|e| e.to_string())?;
            return Ok(json!({ "ok": true }));
        }
        (Method::Post, "/api/ajustar_hora") => {
            // La hora viene del navegador (hora local de la computadora).
            #[derive(Deserialize)]
            struct In { hora: String }
            let i: In = serde_json::from_str(cuerpo).map_err(|e| format!("Datos inválidos: {e}"))?;
            let t = NaiveDateTime::parse_from_str(&i.hora, FMT).map_err(|_| "Hora inválida")?;
            conectar(compartido)?.set_time(t)?;
            let mut db = bloquear(compartido);
            registrar(&mut db, "Reloj", format!("Hora del reloj ajustada a {}", i.hora));
            let _ = guardar(&db);
            return Ok(json!({ "ok": true }));
        }
        (Method::Post, "/api/cerrar") => {
            // Responde primero y luego termina el programa.
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(300));
                std::process::exit(0);
            });
            return Ok(json!({ "ok": true }));
        }
        _ => {}
    }
    let mut db = bloquear(compartido);
    match (metodo, ruta) {
        (Method::Get, "/api/datos") => Ok(json!({
            "config": db.config, "horarios": db.horarios, "empleados": db.empleados, "festivos": db.festivos,
            "total_checadas": db.checadas.len() + db.manuales.len(), "con_clave": !db.clave.is_empty(),
            "ultimo_evento": db.estado.seq, "estado": db.estado,
            "ahora": ahora_local().map(|t| t.format(FMT).to_string()), "version": env!("CARGO_PKG_VERSION"),
            "carpeta": carpeta().display().to_string(),
            "url_red": if db.config.acceso_red { ip_local(&db.config.ip).map(|ip| format!("http://{ip}:{PUERTO_WEB}")) } else { None },
            "respaldos": respaldos().iter().filter_map(|r| r.file_name()?.to_str().map(String::from)).collect::<Vec<_>>()
        })),
        (Method::Get, "/api/historial") => Ok(json!(db.historial.iter().rev().collect::<Vec<_>>())),
        (Method::Get, "/api/vacaciones") => {
            let hoy = query(url, "hoy").and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()).ok_or("Fecha inválida")?;
            Ok(json!(db.empleados.iter().filter_map(|e| saldo_vacaciones(&db, e, hoy)).collect::<Vec<_>>()))
        }
        (Method::Get, "/api/nomina") => {
            let fecha = |k| query(url, k).and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()).ok_or("Fechas inválidas");
            let (desde, hasta) = (fecha("desde")?, fecha("hasta")?);
            if hasta < desde || (hasta - desde).num_days() > 366 {
                return Err("El rango debe ser de máximo un año y 'desde' antes de 'hasta'".into());
            }
            Ok(json!(nomina(&db, desde, hasta, fecha("hoy")?)))
        }
        (Method::Get, "/api/eventos") => {
            // Checadas en tiempo real después de `desde` (número de secuencia).
            let desde: u64 = query(url, "desde").and_then(|s| s.parse().ok()).unwrap_or(0);
            if query(url, "visible").is_some() {
                db.estado.pantalla_visible = ahora_unix();
            }
            Ok(json!(db.estado.eventos.iter().filter(|e| e["seq"].as_u64() > Some(desde)).collect::<Vec<_>>()))
        }
        (Method::Post, "/api/checada") => {
            // Agregar una checada olvidada, o quitar una (del reloj o manual).
            #[derive(Deserialize)]
            struct In { empleado: String, hora: String, #[serde(default)] nota: String, #[serde(default)] quitar: bool }
            let i: In = serde_json::from_str(cuerpo).map_err(|e| format!("Datos inválidos: {e}"))?;
            let t = NaiveDateTime::parse_from_str(&i.hora, FMT).map_err(|_| "Hora inválida (YYYY-MM-DD HH:MM:SS)")?.format(FMT).to_string();
            let Some(quien) = db.empleados.iter().find(|e| e.id == i.empleado).map(|e| format!("{} (ID {})", e.nombre, e.id)) else {
                return Err("Empleado no encontrado".into());
            };
            let nota = if i.nota.trim().is_empty() { String::new() } else { format!(" · nota: {}", i.nota.trim()) };
            let detalle = format!("{} {quien} {t}{nota}", if i.quitar { "Checada quitada:" } else { "Checada agregada a mano:" });
            if i.quitar {
                let manual = db.manuales.iter().find(|m| m.0 == i.empleado && m.1 == t).cloned();
                match manual {
                    Some(m) => {
                        db.manuales.remove(&m);
                    }
                    None if db.checadas.contains(&(i.empleado.clone(), t.clone())) => {
                        db.ignoradas.insert((i.empleado, t));
                    }
                    None => return Err("No existe esa checada".into()),
                }
            } else {
                // Si era una checada del reloj que se había quitado, se restaura.
                if !db.ignoradas.remove(&(i.empleado.clone(), t.clone())) {
                    db.manuales.insert((i.empleado, t, i.nota.trim().to_string()));
                }
            }
            registrar(&mut db, "Checadas", detalle);
            guardar(&db)?;
            Ok(json!({ "ok": true }))
        }
        (Method::Post, "/api/clave") => {
            // Poner, cambiar o quitar (nueva vacía) la contraseña; pide la actual si ya hay una.
            #[derive(Deserialize)]
            struct In { #[serde(default)] actual: String, nueva: String }
            let i: In = serde_json::from_str(cuerpo).map_err(|e| format!("Datos inválidos: {e}"))?;
            if !clave_ok(&db.clave, &i.actual) {
                return Err("La contraseña actual no es correcta".into());
            }
            if i.nueva.is_empty() && db.config.acceso_red {
                return Err("Primero desactiva el acceso desde la red (celular): sin contraseña cualquiera en la red entraría".into());
            }
            let accion = match (db.clave.is_empty(), i.nueva.is_empty()) {
                (true, _) => "Contraseña puesta",
                (false, true) => "Contraseña quitada",
                _ => "Contraseña cambiada",
            };
            db.clave = nueva_clave(&i.nueva);
            registrar(&mut db, "Contraseña", accion.into());
            guardar(&db)?;
            Ok(json!({ "ok": true }))
        }
        (Method::Post, "/api/guardar") => {
            #[derive(Deserialize)]
            struct In { config: Config, horarios: Vec<Horario>, empleados: Vec<Empleado>, #[serde(default)] festivos: Vec<Festivo> }
            let i: In = serde_json::from_str(cuerpo).map_err(|e| format!("Datos inválidos: {e}"))?;
            for h in &i.horarios {
                if hora(&h.entrada).is_none() || hora(&h.salida).is_none() {
                    return Err(format!("Horario '{}': entrada y salida son obligatorias (HH:MM)", h.nombre));
                }
                if h.comida_salida.trim().is_empty() != h.comida_entrada.trim().is_empty() {
                    return Err(format!("Horario '{}': llene salida y regreso de comida, o deje ambos vacíos", h.nombre));
                }
            }
            for e in &i.empleados {
                for v in &e.vacaciones {
                    let ok = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok();
                    if !ok(&v.desde) || !ok(&v.hasta) || v.desde > v.hasta {
                        return Err(format!("{} de '{}': fechas inválidas o 'desde' después de 'hasta'", v.tipo, e.nombre));
                    }
                    if !TIPOS_AUSENCIA.contains(&v.tipo.as_str()) {
                        return Err(format!("Tipo de ausencia inválido: {}", v.tipo));
                    }
                }
            }
            for e in &i.empleados {
                if !e.ingreso.is_empty() && NaiveDate::parse_from_str(&e.ingreso, "%Y-%m-%d").is_err() {
                    return Err(format!("Fecha de ingreso inválida de '{}'", e.nombre));
                }
                if !(e.sueldo_hora >= 0.0) {
                    return Err(format!("Sueldo por hora inválido de '{}'", e.nombre));
                }
                if !e.baja.is_empty() && NaiveDate::parse_from_str(&e.baja, "%Y-%m-%d").is_err() {
                    return Err(format!("Fecha de baja inválida de '{}'", e.nombre));
                }
            }
            for f in &i.festivos {
                if NaiveDate::parse_from_str(&f.fecha, "%Y-%m-%d").is_err() || f.nombre.trim().is_empty() {
                    return Err("Cada día festivo necesita fecha y nombre".into());
                }
            }
            // Solo un reloj en la red local: evita apuntar el programa a un servidor de internet.
            let ip: std::net::Ipv4Addr = i.config.ip.trim().parse().map_err(|_| "La IP del checador no es válida")?;
            if !(ip.is_private() || ip.is_loopback() || ip.is_link_local()) {
                return Err("La IP del checador debe ser de la red local (por ejemplo 192.168.x.x)".into());
            }
            if i.config.auto_minutos > 1440 || i.config.alerta_minutos > 1440 {
                return Err("Los minutos deben ser de 0 a 1440".into());
            }
            if !i.config.inicio.is_empty() && NaiveDate::parse_from_str(&i.config.inicio, "%Y-%m-%d").is_err() {
                return Err("Fecha de inicio de registros inválida".into());
            }
            if !(100..=1_000_000).contains(&i.config.capacidad_reloj) {
                return Err("La capacidad del reloj debe ser de 100 a 1,000,000 checadas".into());
            }
            if i.config.acceso_red && db.clave.is_empty() {
                return Err("Para abrir el programa desde el celular primero pon una contraseña".into());
            }
            let cambio_inicio = db.config.iniciar_con_windows != i.config.iniciar_con_windows;
            let cambio_red = db.config.acceso_red != i.config.acceso_red;
            let antes = (db.config.clone(), std::mem::take(&mut db.horarios), std::mem::take(&mut db.empleados), std::mem::take(&mut db.festivos));
            (db.config, db.horarios, db.empleados, db.festivos) = (i.config, i.horarios, i.empleados, i.festivos);
            registrar_guardado(&mut db, (&antes.0, &antes.1, &antes.2, &antes.3));
            guardar(&db)?;
            if cambio_inicio {
                iniciar_con_sistema(db.config.iniciar_con_windows);
            }
            // El servidor escucha en la red o solo en esta PC desde que arranca: se reinicia solo.
            if cambio_red {
                reiniciar();
            }
            Ok(json!({ "ok": true, "reinicia": cambio_red }))
        }
        (Method::Get, "/api/reporte") => {
            let fecha = |k| query(url, k).and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()).ok_or("Fechas inválidas");
            // "hoy" viene del navegador (hora local del usuario) para no marcar falta en días futuros.
            let (desde, hasta) = (fecha("desde")?, fecha("hasta")?);
            if hasta < desde || (hasta - desde).num_days() > 366 {
                return Err("El rango debe ser de máximo un año y 'desde' antes de 'hasta'".into());
            }
            Ok(json!(reporte(&db, desde, hasta, fecha("hoy")?)))
        }
        _ => Err("No encontrado".into()),
    }
}

/// Command sin ventana de consola (en Windows, un programa sin consola que lanza otro haría parpadear una).
fn comando(programa: &str) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(programa);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// Abre el programa en su propia ventana (Chrome, o si no Edge, en modo aplicación: sin pestañas
/// ni barra de direcciones, con perfil aparte). Si no hay ninguno, usa el navegador predeterminado.
// ponytail: --app window instead of an embedded WebView (wry/WebView2 needs dlltool/MSVC to build).
fn abrir_ventana(url: &str) {
    if cfg!(windows) {
        // Chrome primero (instalado para todos o solo para el usuario), luego Edge.
        let rutas = [
            ("ProgramFiles", r"Google\Chrome\Application\chrome.exe"),
            ("ProgramFiles(x86)", r"Google\Chrome\Application\chrome.exe"),
            ("LOCALAPPDATA", r"Google\Chrome\Application\chrome.exe"),
            ("ProgramFiles(x86)", r"Microsoft\Edge\Application\msedge.exe"),
            ("ProgramFiles", r"Microsoft\Edge\Application\msedge.exe"),
        ];
        let navegador = rutas.iter().filter_map(|(v, r)| std::env::var(v).ok().map(|p| PathBuf::from(p).join(r))).find(|p| p.exists());
        if let Some(nav) = navegador {
            // Un perfil por navegador: Chrome y Edge no comparten el formato del perfil.
            let nombre = nav.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let perfil = std::env::var("LOCALAPPDATA").map(|p| PathBuf::from(p).join(format!(r"RelojChecador\ventana-{nombre}"))).unwrap_or_default();
            let ok = comando(&nav.display().to_string())
                .args([&format!("--app={url}"), "--start-maximized", "--no-first-run", "--no-default-browser-check"])
                .arg(format!("--user-data-dir={}", perfil.display()))
                .spawn();
            if ok.is_ok() {
                return;
            }
        }
    }
    let _ = if cfg!(windows) {
        comando("cmd").args(["/c", "start", "", url]).spawn()
    } else if cfg!(target_os = "macos") {
        comando("open").arg(url).spawn()
    } else {
        comando("xdg-open").arg(url).spawn()
    };
}

/// Arranque automático al iniciar sesión (Windows: registro del usuario, sin permisos de administrador).
// ponytail: Windows only; on macOS/Linux add a LaunchAgent / ~/.config/autostart entry if needed.
fn iniciar_con_sistema(activar: bool) {
    if std::env::var_os("RC_PUERTO").is_some() {
        return; // copia de pruebas: no toca el inicio de Windows de la instalada
    }
    if !cfg!(windows) {
        return;
    }
    let clave = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let _ = if activar {
        let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
        comando("reg").args(["add", clave, "/v", "RelojChecador", "/t", "REG_SZ", "/d", &format!("\"{exe}\" --oculto"), "/f"]).status()
    } else {
        comando("reg").args(["delete", clave, "/v", "RelojChecador", "/f"]).status()
    };
}

/// Descarga automática en segundo plano, para no perder checadas aunque nadie abra la pantalla.
fn descarga_automatica(db: Compartido) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
        let (min, ultima) = {
            let d = bloquear(&db);
            (d.config.auto_minutos, d.estado.ultima_sync)
        };
        if min > 0 && ahora_unix().saturating_sub(ultima) >= min * 60 {
            let _ = sincronizar(&db, false);
        }
    });
}

/// Notificación de Windows 11/10 con el nombre e ícono del programa; no necesita la ventana abierta.
// ponytail: one short-lived PowerShell per punch (~1 s to start) instead of WinRT bindings (the windows crate needs dlltool/MSVC).
fn notificar(titulo: &str, texto: &str) {
    if !cfg!(windows) {
        return;
    }
    // El ícono va a un archivo (Windows lo pide así) y el programa se registra con su nombre (sin admin).
    let dir = std::env::var("LOCALAPPDATA").map(|p| PathBuf::from(p).join("RelojChecador")).unwrap_or_else(|_| carpeta());
    let icono = dir.join("icono.png");
    if !icono.exists() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&icono, include_bytes!("../assets/icono.png"));
    }
    // El texto va en variables de entorno y se escapa como XML: nunca entra al script (los nombres vienen del reloj).
    let script = r#"$k='HKCU:\Software\Classes\AppUserModelId\RelojChecador';
        if(!(Test-Path $k)){New-Item $k -Force|Out-Null};
        Set-ItemProperty $k DisplayName 'Reloj Checador'; Set-ItemProperty $k IconUri $env:RC_ICONO;
        [Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]|Out-Null;
        [Windows.Data.Xml.Dom.XmlDocument,Windows.Data.Xml.Dom.XmlDocument,ContentType=WindowsRuntime]|Out-Null;
        $e=[Security.SecurityElement]; $x=New-Object Windows.Data.Xml.Dom.XmlDocument;
        $x.LoadXml("<toast><visual><binding template='ToastGeneric'><text>$($e::Escape($env:RC_TITULO))</text><text>$($e::Escape($env:RC_TEXTO))</text></binding></visual></toast>");
        [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('RelojChecador').Show([Windows.UI.Notifications.ToastNotification]::new($x))"#;
    let _ = comando("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .env("RC_ICONO", icono)
        .env("RC_TITULO", titulo)
        .env("RC_TEXTO", texto)
        .spawn();
}

/// Quién debía haber llegado hace más de `min` minutos y no ha checado (sin ausencia ni festivo).
fn sin_llegar(db: &Db, ahora: NaiveDateTime, min: i64) -> Vec<(String, String)> {
    let hoy = ahora.date();
    db.empleados
        .iter()
        .filter_map(|e| {
            let f = dia(db, e, hoy, hoy)?;
            let entrada = hora(f.horario.first()?)?;
            (f.incidencias == "Sin checar" && ahora >= hoy.and_time(entrada) + Duration::minutes(min)).then(|| (e.id.clone(), e.nombre.clone()))
        })
        .collect()
}

/// Avisa (una vez al día por persona) si alguien no ha llegado `alerta_minutos` después de su entrada.
fn alerta_no_llegada(db: Compartido) {
    std::thread::spawn(move || {
        let mut avisados: BTreeSet<(NaiveDate, String)> = BTreeSet::new();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
            let Some(ahora) = ahora_local() else { continue };
            let d = bloquear(&db);
            if d.config.alerta_minutos == 0 {
                continue;
            }
            for (id, nombre) in sin_llegar(&d, ahora, d.config.alerta_minutos as i64) {
                if avisados.insert((ahora.date(), id)) {
                    notificar(&format!("{nombre} no ha llegado"), &format!("No ha checado entrada · {}", ahora.format("%H:%M")));
                }
            }
            avisados.retain(|(f, _)| *f == ahora.date());
        }
    });
}

/// Tiempo real: una conexión abierta al reloj que avisa cada checada al instante.
/// Si se corta, reconecta; la descarga automática sigue de respaldo por si se pierde algún aviso.
fn tiempo_real(db: Compartido) {
    std::thread::spawn(move || loop {
        // Al (re)conectar, primero se baja lo que se checó mientras no había conexión (y se avisa si es reciente).
        let _ = sincronizar(&db, false); // si falla, el error queda en el estado y el tiempo real sigue
        let inicio = std::time::Instant::now();
        if let Ok(mut zk) = conectar(&db) {
            bloquear(&db).estado.tiempo_real = true;
            // Sin avisos en 5 min se reconecta, para detectar conexiones muertas (reloj apagado o sin red).
            let _ = zk.escuchar(std::time::Duration::from_secs(300), |id, t| {
                let mut d = bloquear(&db);
                let nueva = d.checadas.insert((id.clone(), t.format(FMT).to_string()));
                if nueva {
                    let _ = guardar(&d);
                }
                avisar_checada(&mut d, &id, t, nueva);
            });
            bloquear(&db).estado.tiempo_real = false;
        }
        // Reconexión inmediata tras los 5 min normales (antes esperaba 10 s y ahí se perdían avisos);
        // solo espera si la conexión falló rápido (reloj apagado o sin red), para no insistir sin parar.
        if inicio.elapsed() < std::time::Duration::from_secs(30) {
            std::thread::sleep(std::time::Duration::from_secs(10));
        }
    });
}

/// Aviso de una checada: en la pantalla (lista de eventos) y, si la ventana no está a la vista, en Windows.
fn avisar_checada(d: &mut Db, id: &str, t: NaiveDateTime, nueva: bool) {
    let mut ev = evento(d, id, t, nueva);
    d.estado.seq += 1;
    ev["seq"] = json!(d.estado.seq);
    // Máximo un aviso cada 2 s: un equipo falso no puede lanzar cientos de PowerShell.
    if ahora_unix().saturating_sub(d.estado.pantalla_visible) > 8 && ahora_unix() >= d.estado.ultimo_aviso + 2 {
        d.estado.ultimo_aviso = ahora_unix();
        let hora = ev["hora"].as_str().unwrap_or("").get(11..).unwrap_or("").to_string();
        let inc = ev["incidencias"].as_str().unwrap_or("");
        notificar(&format!("{} · {}", ev["nombre"].as_str().unwrap_or(""), ev["tipo"].as_str().unwrap_or("")),
            &if inc.is_empty() { hora } else { format!("{hora} · {inc}") });
    }
    d.estado.eventos.push(ev);
    let sobran = d.estado.eventos.len().saturating_sub(50);
    d.estado.eventos.drain(..sobran);
}

/// Responde una petición /api/... Las que hablan con el reloj van en otro hilo para no congelar la pantalla.
fn atender_api(db: &Compartido, mut req: tiny_http::Request, puerto: u16, red: bool) {
    let cab = |n: &'static str| req.headers().iter().find(|h| h.field.equiv(n)).map(|h| h.value.as_str().to_string());
    let (host, origen, clave) = (cab("Host"), cab("Origin"), cab("X-Clave"));
    let respuesta = |codigo: u16, v: Value| {
        Response::from_string(v.to_string())
            .with_status_code(codigo)
            .with_header(Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap())
    };
    if !peticion_local(host.as_deref(), origen.as_deref(), clave.is_some(), puerto, red) {
        let _ = req.respond(respuesta(403, json!({ "error": "Solo desde la pantalla del programa" })));
        return;
    }
    if req.body_length().unwrap_or(0) > 10 << 20 {
        let _ = req.respond(respuesta(413, json!({ "error": "Datos demasiado grandes" })));
        return;
    }
    let url = req.url().to_string();
    let lenta = matches!(url.split('?').next(), Some("/api/sincronizar" | "/api/hora_reloj" | "/api/info_reloj" | "/api/ajustar_hora" | "/api/actualizacion" | "/api/actualizar"));
    let db = db.clone();
    let atender = move || {
        let mut cuerpo = String::new();
        use std::io::Read;
        let _ = <&mut dyn Read as Read>::take(req.as_reader(), 10 << 20).read_to_string(&mut cuerpo);
        let clave = clave.unwrap_or_default();
        // Tras 5 fallos seguidos, 2 s sin revisar la contraseña (429 de inmediato, sin congelar la pantalla):
        // adivinarla deja de ser práctico.
        let permitido = {
            let mut d = bloquear(&db);
            if ahora_unix() < d.estado.bloqueado_hasta {
                None
            } else {
                let ok = clave_ok(&d.clave, &clave);
                d.estado.fallos = if ok { 0 } else { d.estado.fallos + 1 };
                if d.estado.fallos >= 5 {
                    d.estado.bloqueado_hasta = ahora_unix() + 2;
                }
                Some(ok)
            }
        };
        let (codigo, v) = if permitido.is_none() {
            (429, json!({ "error": "Demasiados intentos; espera unos segundos", "clave": true }))
        } else if permitido == Some(false) {
            (401, json!({ "error": "Contraseña requerida", "clave": true }))
        } else {
            match manejar(&db, req.method(), &url, &cuerpo) {
                Ok(v) => (200, v),
                Err(e) => (400, json!({ "error": e })),
            }
        };
        let _ = req.respond(respuesta(codigo, v));
    };
    if lenta {
        std::thread::spawn(atender);
    } else {
        atender();
    }
}

fn main() {
    // RC_PUERTO: otro puerto para una copia de pruebas sin tocar la instalada.
    let puerto = std::env::var("RC_PUERTO").ok().and_then(|p| p.parse().ok()).unwrap_or(PUERTO_WEB);
    let url = format!("http://localhost:{puerto}");
    let oculto = std::env::args().any(|a| a == "--oculto");
    let mut db = cargar();
    // Solo esta PC, salvo "acceso desde la red" (celular), que exige contraseña.
    let red = db.config.acceso_red && !db.clave.is_empty();
    let Ok(server) = Server::http((if red { "0.0.0.0" } else { "127.0.0.1" }, puerto)) else {
        // Ya está abierto (o el puerto está ocupado): solo se abre la pantalla.
        if !oculto {
            abrir_ventana(&url);
        }
        return;
    };
    // Quedó de una actualización.
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("viejo.exe"));
    }
    if !db.clave.is_empty() && !db.clave.starts_with("s2$") {
        db.clave = nueva_clave(&db.clave); // versiones viejas la guardaban en texto
        // Que el texto tampoco quede en checador.json ni en los respaldos.
        for f in std::iter::once(ruta_db()).chain(respaldos()) {
            if let Some(mut v) = std::fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok()) {
                if v["clave"].as_str().is_some_and(|c| !c.is_empty() && !c.starts_with("s2$")) {
                    v["clave"] = json!(db.clave);
                    let _ = std::fs::write(&f, serde_json::to_vec_pretty(&v).unwrap_or_default());
                }
            }
        }
    }
    iniciar_con_sistema(db.config.iniciar_con_windows);
    let db: Compartido = Arc::new(Mutex::new(db));
    descarga_automatica(db.clone());
    tiempo_real(db.clone());
    alerta_no_llegada(db.clone());
    if !oculto {
        abrir_ventana(&url);
    }

    for req in server.incoming_requests() {
        let url = req.url().to_string();
        let resp = if url == "/favicon.png" {
            Response::from_data(&include_bytes!("../assets/favicon.png")[..])
                .with_header(Header::from_bytes("Content-Type", "image/png").unwrap())
        } else if url == "/logo.png" {
            Response::from_data(&include_bytes!("../assets/icono.png")[..])
                .with_header(Header::from_bytes("Content-Type", "image/png").unwrap())
        } else if url == "/" || url.starts_with("/?") {
            Response::from_string(include_str!("index.html"))
                .with_header(Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap())
        } else {
            atender_api(&db, req, puerto, red);
            continue;
        };
        let _ = req.respond(resp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baja_e_historial() {
        let mut db: Db = serde_json::from_str(r#"{
            "horarios":[{"id":1,"nombre":"Oficina","entrada":"09:00","salida":"18:00","comida_salida":"","comida_entrada":"","tolerancia":10,"dias":[1,2,3,4,5]}],
            "empleados":[{"id":"1","nombre":"Ana","horarios":[1]},{"id":"2","nombre":"Beto","horarios":[1]}],
            "checadas":[["2","2026-12-14 09:00:00"],["2","2026-12-14 18:00:00"]]}"#).unwrap();
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        // Beto se va el lunes 14: conserva ese día, ya no aparece (ni como falta) después.
        let antes = (db.config.clone(), db.horarios.clone(), db.empleados.clone(), db.festivos.clone());
        db.empleados[1].baja = "2026-12-14".into();
        db.empleados[0].area = "Cocina".into();
        db.empleados.push(Empleado { id: "3".into(), nombre: "Caro".into(), horarios: vec![1], horario: None, vacaciones: vec![], ingreso: String::new(), sueldo_hora: 0.0, area: String::new(), baja: String::new() });
        db.horarios[0].tolerancia = 15;
        registrar_guardado(&mut db, (&antes.0, &antes.1, &antes.2, &antes.3));
        let filas = reporte(&db, d("2026-12-14"), d("2026-12-16"), d("2026-12-17"));
        assert_eq!(filas.iter().filter(|f| f.empleado == "2").map(|f| f.fecha.as_str()).collect::<Vec<_>>(), ["2026-12-14"]);
        assert_eq!(filas.iter().filter(|f| f.empleado == "1").count(), 3);
        let h: Vec<&str> = db.historial.iter().map(|c| c.detalle.as_str()).collect();
        assert_eq!(h, ["Ana (ID 1): cambió área", "Baja: Beto (ID 2) desde 2026-12-14", "Empleado agregado: Caro (ID 3)", "Horario Oficina: cambió tolerancia"]);
        // Inicio de registros el martes 15: el lunes 14 ya no existe para nadie (ni como falta).
        db.config.inicio = "2026-12-15".into();
        let filas = reporte(&db, d("2026-12-14"), d("2026-12-16"), d("2026-12-17"));
        assert!(filas.iter().all(|f| f.fecha != "2026-12-14") && filas.iter().any(|f| f.fecha == "2026-12-15"));
        db.config.inicio.clear();
        // Sin cambios no se registra nada.
        let n = db.historial.len();
        let igual = (db.config.clone(), db.horarios.clone(), db.empleados.clone(), db.festivos.clone());
        registrar_guardado(&mut db, (&igual.0, &igual.1, &igual.2, &igual.3));
        assert_eq!(db.historial.len(), n);
    }

    #[test]
    fn seguridad_origen_y_clave() {
        let p = 8080;
        // La pantalla del programa: sí.
        assert!(peticion_local(Some("localhost:8080"), None, true, p, false));
        assert!(peticion_local(Some("127.0.0.1:8080"), Some("http://127.0.0.1:8080"), true, p, false));
        // Página ajena (CSRF), sin encabezado propio, o DNS rebinding: no.
        assert!(!peticion_local(Some("localhost:8080"), Some("http://evil.com"), true, p, false));
        assert!(!peticion_local(Some("localhost:8080"), None, false, p, false));
        assert!(!peticion_local(Some("evil.com:8080"), None, true, p, false));
        assert!(!peticion_local(None, None, true, p, false));
        assert!(!peticion_local(Some("127.0.0.1:9999"), None, true, p, false));
        // Celular en la red: solo con el acceso activado, solo IP privada (nunca dominio) y mismo origen.
        assert!(!peticion_local(Some("192.168.68.20:8080"), None, true, p, false));
        assert!(peticion_local(Some("192.168.68.20:8080"), Some("http://192.168.68.20:8080"), true, p, true));
        assert!(!peticion_local(Some("rebind.evil.com:8080"), Some("http://rebind.evil.com:8080"), true, p, true));
        assert!(!peticion_local(Some("8.8.8.8:8080"), None, true, p, true));
        assert!(!peticion_local(Some("192.168.68.20:8080"), Some("http://evil.com"), true, p, true));
        assert!(version("v1.10.0") > version("1.9.9") && version("1.7.1") == version("v1.7.1"));
        // Contraseña con hash: no se guarda el texto, y la de versiones viejas en texto aún entra.
        let h = nueva_clave("Fiesta2026");
        assert!(h.starts_with("s2$") && !h.contains("Fiesta2026"));
        assert!(clave_ok(&h, "Fiesta2026") && !clave_ok(&h, "fiesta2026") && !clave_ok(&h, ""));
        assert_ne!(h, nueva_clave("Fiesta2026")); // sal distinta
        assert!(clave_ok("", "lo-que-sea") && clave_ok("vieja", "vieja") && !clave_ok("vieja", "otra"));
    }

    fn t(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(&format!("2026-12-14 {s}:00"), FMT).unwrap() // lunes
    }

    #[test]
    fn dia_con_comida() {
        let h = Horario {
            id: 1, nombre: "Oficina".into(), entrada: "08:00".into(), salida: "17:00".into(),
            comida_salida: "13:00".into(), comida_entrada: "14:00".into(), tolerancia: 10, dias: vec![1, 2, 3, 4, 5],
        };
        let d = t("00:00").date();
        let hoy = d + Duration::days(1);
        // Retardo + doble checada + comida de 75 min.
        let f = calcular_dia(d, &[t("08:15"), t("08:16"), t("13:00"), t("14:15"), t("17:05")], Some(&h), hoy, None).unwrap();
        assert_eq!((f.entrada.as_str(), f.salida_comida.as_str(), f.regreso_comida.as_str(), f.salida.as_str()), ("08:15", "13:00", "14:15", "17:05"));
        assert_eq!(f.horas, "7:35");
        assert_eq!(f.incidencias, "Retardo 15 min, Comida excedida 15 min");
        // Dentro de tolerancia, sin incidencias.
        let f = calcular_dia(d, &[t("08:05"), t("13:00"), t("14:00"), t("17:00")], Some(&h), hoy, None).unwrap();
        assert_eq!(f.incidencias, "");
        // No checó comida: se descuenta la hora de comida del horario.
        let f = calcular_dia(d, &[t("08:00"), t("17:00")], Some(&h), hoy, None).unwrap();
        assert_eq!((f.horas.as_str(), f.incidencias.as_str()), ("8:00", "Checadas incompletas"));
        // Falta en día laboral pasado; "Sin checar" hoy; nada en día futuro.
        assert_eq!(calcular_dia(d, &[], Some(&h), hoy, None).unwrap().incidencias, "Falta");
        assert_eq!(calcular_dia(d, &[], Some(&h), d, None).unwrap().incidencias, "Sin checar");
        assert!(calcular_dia(d + Duration::days(1), &[], Some(&h), d, None).is_none());
        // Horas extra: salir 1:20 después de la salida; 5 min tarde (dentro de tolerancia) no cuenta.
        let f = calcular_dia(d, &[t("08:00"), t("13:00"), t("14:00"), t("18:20")], Some(&h), hoy, None).unwrap();
        assert_eq!((f.extra, f.incidencias.as_str()), (80, "Horas extra 1:20"));
        assert_eq!(calcular_dia(d, &[t("08:00"), t("13:00"), t("14:00"), t("17:05")], Some(&h), hoy, None).unwrap().extra, 0);
        // Vacaciones: en lugar de falta (también en días futuros); si checó, se calcula normal.
        assert_eq!(calcular_dia(d, &[], Some(&h), d, Some("Vacaciones")).unwrap().incidencias, "Vacaciones");
        assert_eq!(calcular_dia(d, &[t("08:00"), t("13:00"), t("14:00"), t("17:00")], Some(&h), hoy, Some("Vacaciones")).unwrap().incidencias, "");
        let e = Empleado { id: "1".into(), nombre: String::new(), horarios: vec![], horario: None, vacaciones: vec![Vacacion { desde: "2026-12-14".into(), hasta: "2026-12-18".into(), tipo: "Incapacidad".into(), nota: String::new() }], ingreso: String::new(), sueldo_hora: 0.0, area: String::new(), baja: String::new() };
        assert_eq!((e.ausencia(d), e.ausencia(d + Duration::days(4)), e.ausencia(d + Duration::days(5))), (Some("Incapacidad"), Some("Incapacidad"), None));
        // Vacaciones guardadas por la versión 1.2 (sin tipo) se leen como "Vacaciones".
        let v: Vacacion = serde_json::from_str(r#"{"desde":"2026-12-14","hasta":"2026-12-15"}"#).unwrap();
        assert_eq!(v.tipo, "Vacaciones");
        // Sin comida: 2 checadas, salida anticipada.
        let h2 = Horario { comida_salida: "".into(), comida_entrada: "".into(), ..h };
        let f = calcular_dia(d, &[t("07:55"), t("16:30")], Some(&h2), hoy, None).unwrap();
        assert_eq!(f.incidencias, "Salida anticipada 30 min");
    }

    #[test]
    fn festivo_manuales_y_aviso() {
        let mut db: Db = serde_json::from_str(r#"{
            "horarios":[{"id":1,"nombre":"","entrada":"09:00","salida":"19:00","comida_salida":"14:00","comida_entrada":"16:00","tolerancia":10,"dias":[1,2,3,4,5]}],
            "empleados":[{"id":"1","nombre":"Ana","horarios":[1]}],
            "festivos":[{"fecha":"2026-12-25","nombre":"Navidad"}],
            "checadas":[["1","2026-12-14 09:00:00"],["1","2026-12-14 14:00:00"],["1","2026-12-14 14:00:30"]]}"#).unwrap();
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let at = |s: &str| NaiveDateTime::parse_from_str(s, FMT).unwrap();
        let e = db.empleados[0].clone();
        assert_eq!(dia(&db, &e, d("2026-12-25"), d("2026-12-31")).unwrap().incidencias, "Festivo: Navidad");
        // Tipo de cada checada para el aviso en pantalla.
        assert_eq!(evento(&db, "1", at("2026-12-14 09:00:00"), true)["tipo"], "Entrada");
        assert_eq!(evento(&db, "1", at("2026-12-14 14:00:00"), true)["tipo"], "Salida a comer");
        assert_eq!(evento(&db, "1", at("2026-12-14 14:00:30"), true)["tipo"], "Checada repetida");
        assert_eq!(evento(&db, "1", at("2026-12-14 09:00:00"), true)["nombre"], "Ana");
        // Checada olvidada agregada a mano y una del reloj quitada.
        db.manuales.insert(("1".into(), "2026-12-14 19:00:00".into(), "olvidó checar".into()));
        db.ignoradas.insert(("1".into(), "2026-12-14 14:00:00".into()));
        let f = dia(&db, &e, d("2026-12-14"), d("2026-12-31")).unwrap();
        assert_eq!((f.entrada.as_str(), f.salida.as_str()), ("09:00", "19:00"));
        assert_eq!(f.checadas, vec![("09:00:00".to_string(), false), ("14:00:30".to_string(), false), ("19:00:00".to_string(), true)]);
        assert!(f.incidencias.ends_with("Checada manual"));
    }

    #[test]
    fn vacaciones_ley_nomina_y_alerta() {
        assert_eq!([0, 1, 2, 5, 6, 10, 11, 16, 31].map(dias_por_ley), [0, 12, 14, 20, 22, 22, 24, 26, 32]);
        let mut db: Db = serde_json::from_str(r#"{
            "horarios":[{"id":1,"nombre":"","entrada":"09:00","salida":"17:00","tolerancia":10,"dias":[1,2,3,4,5]}],
            "empleados":[{"id":"1","nombre":"Ana","horarios":[1],"ingreso":"2024-03-01","sueldo_hora":100,
                "vacaciones":[{"desde":"2026-07-06","hasta":"2026-07-12"},{"desde":"2026-02-23","hasta":"2026-02-27"}]}],
            "checadas":[["1","2026-12-14 09:00:00"],["1","2026-12-14 21:00:00"],["1","2026-12-15 09:00:00"],["1","2026-12-15 20:00:00"]]}"#).unwrap();
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        // 2 años cumplidos el 1-mar-2026: 14 días; tomó 5 laborales en julio (el de febrero es del año anterior).
        let s = saldo_vacaciones(&db, &db.empleados[0], d("2026-12-17")).unwrap();
        assert_eq!((s["anios"].as_i64(), s["derecho"].as_i64(), s["tomados"].as_i64(), s["restantes"].as_i64()), (Some(2), Some(14), Some(5), Some(9)));
        assert_eq!(s["periodo_desde"], "2026-03-01");
        // Horas extra: lunes 4 h, martes 3 h = 7 h, todas dobles (menos de 9 en la semana): 7 * 100 * 2.
        let n = &nomina(&db, d("2026-12-14"), d("2026-12-18"), d("2026-12-31"))[0];
        assert_eq!((n["minutos_extra"].as_i64(), n["minutos_dobles"].as_i64(), n["minutos_triples"].as_i64()), (Some(420), Some(420), Some(0)));
        assert_eq!(n["pago_extra"].as_f64(), Some(1400.0));
        // Fila con horario esperado, para la línea de tiempo.
        assert_eq!(dia(&db, &db.empleados[0], d("2026-12-14"), d("2026-12-31")).unwrap().horario, ["09:00", "17:00"]);
        // No ha llegado: jueves 17-dic sin checadas; 9:20 con alerta de 15 min, sí; 9:10, todavía no.
        let at = |s: &str| NaiveDateTime::parse_from_str(s, FMT).unwrap();
        assert_eq!(sin_llegar(&db, at("2026-12-17 09:20:00"), 15), [("1".to_string(), "Ana".to_string())]);
        assert!(sin_llegar(&db, at("2026-12-17 09:10:00"), 15).is_empty());
        db.empleados[0].vacaciones.push(Vacacion { desde: "2026-12-17".into(), hasta: "2026-12-17".into(), tipo: "Permiso".into(), nota: String::new() });
        assert!(sin_llegar(&db, at("2026-12-17 09:20:00"), 15).is_empty());
    }

    #[test]
    fn varios_horarios_por_empleado() {
        let h = |id, e: &str, cs: &str, ce: &str, s: &str, dias| Horario {
            id, nombre: String::new(), entrada: e.into(), salida: s.into(), comida_salida: cs.into(), comida_entrada: ce.into(), tolerancia: 10, dias,
        };
        let todos = [h(1, "09:00", "14:00", "16:00", "19:00", vec![1, 2, 3, 4, 5]), h(2, "09:00", "", "", "15:00", vec![6])];
        let e = Empleado { id: "1".into(), nombre: "Jose".into(), horarios: vec![1, 2], horario: None, vacaciones: vec![], ingreso: String::new(), sueldo_hora: 0.0, area: String::new(), baja: String::new() };
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let at = |f: &str, s: &str| NaiveDateTime::parse_from_str(&format!("{f} {s}:00"), FMT).unwrap();
        // Viernes 18-dic: horario Lun-Vie, 4 checadas, 8 horas.
        let f = calcular_dia(d("2026-12-18"), &[at("2026-12-18", "09:00"), at("2026-12-18", "14:00"), at("2026-12-18", "16:00"), at("2026-12-18", "19:00")], e.horario_del_dia(&todos, d("2026-12-18")), d("2026-12-31"), None).unwrap();
        assert_eq!((f.horas.as_str(), f.incidencias.as_str()), ("8:00", ""));
        // Sábado 19-dic: horario de sábado, 2 checadas, sale 14:30 -> salida anticipada.
        let f = calcular_dia(d("2026-12-19"), &[at("2026-12-19", "09:05"), at("2026-12-19", "14:30")], e.horario_del_dia(&todos, d("2026-12-19")), d("2026-12-31"), None).unwrap();
        assert_eq!((f.horas.as_str(), f.incidencias.as_str()), ("5:25", "Salida anticipada 30 min"));
        // Jornada corta sin cubrir la comida (caso real 12:15-12:22): no descuenta comida, sin horas negativas.
        let f = calcular_dia(d("2026-12-17"), &[at("2026-12-17", "12:15"), at("2026-12-17", "12:22")], e.horario_del_dia(&todos, d("2026-12-17")), d("2026-12-31"), None).unwrap();
        assert_eq!(f.horas, "0:07");
        // Caso real: 12:29, 14:02, 16:06 hoy (aún no sale): entrada, comida y regreso; sin "salida anticipada".
        let f = calcular_dia(d("2026-12-17"), &[at("2026-12-17", "12:29"), at("2026-12-17", "14:02"), at("2026-12-17", "16:06")], e.horario_del_dia(&todos, d("2026-12-17")), d("2026-12-17"), None).unwrap();
        assert_eq!((f.entrada.as_str(), f.salida_comida.as_str(), f.regreso_comida.as_str(), f.salida.as_str(), f.horas.as_str()), ("12:29", "14:02", "16:06", "", "1:33"));
        assert_eq!(f.incidencias, "Retardo 209 min");
        // Olvidó checar la salida a comer: 09:00, 16:00, 19:00 -> entrada, regreso, salida (no se recorren).
        let f = calcular_dia(d("2026-12-16"), &[at("2026-12-16", "09:00"), at("2026-12-16", "16:00"), at("2026-12-16", "19:00")], e.horario_del_dia(&todos, d("2026-12-16")), d("2026-12-31"), None).unwrap();
        assert_eq!((f.salida_comida.as_str(), f.regreso_comida.as_str(), f.salida.as_str(), f.incidencias.as_str()), ("", "16:00", "19:00", "Checadas incompletas"));
        // Domingo sin checadas: no es falta.
        assert!(calcular_dia(d("2026-12-20"), &[], e.horario_del_dia(&todos, d("2026-12-20")), d("2026-12-31"), None).is_none());
        // Formato viejo (un solo horario) sigue funcionando.
        let viejo: Empleado = serde_json::from_str(r#"{"id":"1","nombre":"x","horario":2}"#).unwrap();
        assert_eq!(viejo.horario_del_dia(&todos, d("2026-12-19")).unwrap().id, 2);
    }

    #[test]
    fn parametro_query() {
        assert_eq!(query("/api/reporte?desde=2026-01-01&hasta=2026-01-31", "hasta").as_deref(), Some("2026-01-31"));
    }
}
