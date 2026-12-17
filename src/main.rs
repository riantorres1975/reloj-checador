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
}

fn quince() -> u64 {
    15
}
fn si() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Config { ip: "192.168.68.101".into(), puerto: 4370, password: 0, auto_minutos: 15, iniciar_con_windows: true }
    }
}

/// Estado en memoria (no se guarda): para mostrar en la pantalla.
#[derive(Serialize, Default, Clone)]
struct Estado {
    /// Segundos Unix de la última descarga correcta (el navegador la muestra en hora local).
    ultima_sync: u64,
    ultimo_error: String,
}

fn ahora_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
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
    /// Periodos de vacaciones (fechas "YYYY-MM-DD", ambos días incluidos).
    #[serde(default)]
    vacaciones: Vec<Vacacion>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Vacacion {
    desde: String,
    hasta: String,
}

impl Empleado {
    fn de_vacaciones(&self, fecha: NaiveDate) -> bool {
        let f = fecha.to_string(); // "YYYY-MM-DD" se compara bien como texto
        self.vacaciones.iter().any(|v| v.desde <= f && f <= v.hasta)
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
    #[serde(skip)]
    estado: Estado,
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
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    // Un respaldo por día (fecha UTC); se conservan los últimos RESPALDOS.
    let hoy = chrono::DateTime::from_timestamp(ahora_unix() as i64, 0).map_or(String::new(), |d| d.date_naive().to_string());
    let dir = carpeta().join("respaldos");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(format!("checador-{hoy}.json")), &datos);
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
    incidencias: String,
}

/// One report row for an employee on a day. `p` = that day's punches, sorted.
// ponytail: punches are assigned by order on the same calendar day; night shifts that cross midnight need pairing logic.
fn calcular_dia(fecha: NaiveDate, p: &[NaiveDateTime], h: Option<&Horario>, hoy: NaiveDate, vacaciones: bool) -> Option<Fila> {
    // Drop double-taps (same person checking twice within 2 minutes).
    let mut c: Vec<NaiveDateTime> = vec![];
    for &t in p {
        if c.last().map_or(true, |&u| t - u >= Duration::minutes(2)) {
            c.push(t);
        }
    }
    let laboral = h.map_or(false, |h| h.dias.contains(&fecha.weekday().number_from_monday()));
    let mut f = Fila { fecha: fecha.to_string(), ..Default::default() };
    let mut inc: Vec<String> = vec![];

    if c.is_empty() {
        if laboral && vacaciones {
            f.incidencias = "Vacaciones".into();
            return Some(f);
        }
        if laboral && fecha < hoy {
            f.incidencias = "Falta".into();
            return Some(f);
        }
        return None;
    }
    if h.is_some() && !laboral {
        inc.push("Día no laboral".into());
    }

    let con_comida = h.map_or(false, |h| hora(&h.comida_salida).is_some() && hora(&h.comida_entrada).is_some());
    let esperadas = if con_comida { 4 } else { 2 };
    f.entrada = hm(c[0]);
    if c.len() >= 2 {
        f.salida = hm(*c.last().unwrap());
    }
    let mut comida = Duration::zero();
    if con_comida && c.len() >= 4 {
        f.salida_comida = hm(c[1]);
        f.regreso_comida = hm(c[2]);
        comida = c[2] - c[1];
    } else if con_comida {
        // No checó la comida: se descuenta la comida del horario.
        // Solo si estuvo antes y después de la comida (no en una jornada cortada).
        let h = h.unwrap();
        let (cs, ce) = (fecha.and_time(hora(&h.comida_salida).unwrap()), fecha.and_time(hora(&h.comida_entrada).unwrap()));
        if c[0] <= cs && *c.last().unwrap() >= ce {
            comida = ce - cs;
        }
    }
    if c.len() < esperadas {
        inc.push("Checadas incompletas".into());
    } else if c.len() > esperadas {
        inc.push(format!("{} checadas extra", c.len() - esperadas));
    }
    if c.len() >= 2 {
        let t = (*c.last().unwrap() - c[0] - comida).max(Duration::zero());
        f.horas = format!("{}:{:02}", t.num_hours(), t.num_minutes() % 60);
    }

    if let (Some(h), true) = (h, laboral) {
        if let Some(e) = hora(&h.entrada) {
            let tarde = min(c[0] - fecha.and_time(e));
            if tarde > h.tolerancia {
                f.retardo = tarde;
                inc.push(format!("Retardo {tarde} min"));
            }
        }
        if let (Some(s), true) = (hora(&h.salida), c.len() >= 2) {
            let antes = min(fecha.and_time(s) - *c.last().unwrap());
            if antes > 0 {
                inc.push(format!("Salida anticipada {antes} min"));
            }
        }
        if let (Some(a), Some(b), true) = (hora(&h.comida_salida), hora(&h.comida_entrada), con_comida && c.len() >= 4) {
            let exceso = min(comida - (b - a));
            if exceso > h.tolerancia {
                inc.push(format!("Comida excedida {exceso} min"));
            }
        }
    }
    f.incidencias = inc.join(", ");
    Some(f)
}

fn reporte(db: &Db, desde: NaiveDate, hasta: NaiveDate, hoy: NaiveDate) -> Vec<Fila> {
    let mut filas = vec![];
    for e in &db.empleados {
        let mut d = desde;
        while d <= hasta {
            let dia = d.to_string();
            let p: Vec<NaiveDateTime> = db
                .checadas
                .range((e.id.clone(), dia.clone())..(e.id.clone(), format!("{dia} 99")))
                .filter_map(|(_, t)| NaiveDateTime::parse_from_str(t, FMT).ok())
                .collect();
            if let Some(mut f) = calcular_dia(d, &p, e.horario_del_dia(&db.horarios, d), hoy, e.de_vacaciones(d)) {
                f.empleado = e.id.clone();
                f.nombre = e.nombre.clone();
                filas.push(f);
            }
            d += Duration::days(1);
        }
    }
    filas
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
fn sincronizar(db: &Compartido) -> Result<Value, String> {
    let leido = conectar(db).and_then(|mut zk| {
        let usuarios = zk.users()?;
        let registros = zk.attendance(&usuarios)?;
        Ok((usuarios, registros))
    });
    let mut db = bloquear(db);
    let (usuarios, registros) = leido.inspect_err(|e| db.estado.ultimo_error = e.clone())?;
    let r = combinar(&mut db, usuarios, registros);
    if r.is_ok() {
        db.estado = Estado { ultima_sync: ahora_unix(), ultimo_error: String::new() };
    }
    r
}

fn combinar(db: &mut Db, usuarios: Vec<zk::User>, registros: Vec<(String, NaiveDateTime)>) -> Result<Value, String> {
    let mut nuevos_emp = 0;
    for u in usuarios {
        if !db.empleados.iter().any(|e| e.id == u.user_id) {
            let nombre = if u.name.is_empty() { format!("Empleado {}", u.user_id) } else { u.name };
            db.empleados.push(Empleado { id: u.user_id, nombre, horarios: vec![], horario: None, vacaciones: vec![] });
            nuevos_emp += 1;
        }
    }
    let antes = db.checadas.len();
    for (id, t) in &registros {
        db.checadas.insert((id.clone(), t.format(FMT).to_string()));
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
        (Method::Post, "/api/sincronizar") => return sincronizar(compartido),
        (Method::Get, "/api/hora_reloj") => {
            let t = conectar(compartido)?.time()?;
            return Ok(json!({ "hora": t.format(FMT).to_string() }));
        }
        (Method::Post, "/api/ajustar_hora") => {
            // La hora viene del navegador (hora local de la computadora).
            #[derive(Deserialize)]
            struct In { hora: String }
            let i: In = serde_json::from_str(cuerpo).map_err(|e| format!("Datos inválidos: {e}"))?;
            let t = NaiveDateTime::parse_from_str(&i.hora, FMT).map_err(|_| "Hora inválida")?;
            conectar(compartido)?.set_time(t)?;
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
            "config": db.config, "horarios": db.horarios, "empleados": db.empleados, "total_checadas": db.checadas.len(),
            "estado": db.estado, "version": env!("CARGO_PKG_VERSION")
        })),
        (Method::Post, "/api/guardar") => {
            #[derive(Deserialize)]
            struct In { config: Config, horarios: Vec<Horario>, empleados: Vec<Empleado> }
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
                        return Err(format!("Vacaciones de '{}': fechas inválidas o 'desde' después de 'hasta'", e.nombre));
                    }
                }
            }
            let cambio_inicio = db.config.iniciar_con_windows != i.config.iniciar_con_windows;
            (db.config, db.horarios, db.empleados) = (i.config, i.horarios, i.empleados);
            guardar(&db)?;
            if cambio_inicio {
                iniciar_con_sistema(db.config.iniciar_con_windows);
            }
            Ok(json!({ "ok": true }))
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
                .args([&format!("--app={url}"), "--window-size=1300,900", "--no-first-run", "--no-default-browser-check"])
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
            let _ = sincronizar(&db);
        }
    });
}

fn main() {
    let url = format!("http://localhost:{PUERTO_WEB}");
    let oculto = std::env::args().any(|a| a == "--oculto");
    // ponytail: localhost only, no login. Bind 0.0.0.0 + add auth if other PCs need access.
    let Ok(server) = Server::http(("127.0.0.1", PUERTO_WEB)) else {
        // Ya está abierto (o el puerto está ocupado): solo se abre la pantalla.
        if !oculto {
            abrir_ventana(&url);
        }
        return;
    };
    let db = cargar();
    iniciar_con_sistema(db.config.iniciar_con_windows);
    let db: Compartido = Arc::new(Mutex::new(db));
    descarga_automatica(db.clone());
    if !oculto {
        abrir_ventana(&url);
    }

    for mut req in server.incoming_requests() {
        let url = req.url().to_string();
        let resp = if url == "/favicon.png" {
            Response::from_data(&include_bytes!("../assets/favicon.png")[..])
                .with_header(Header::from_bytes("Content-Type", "image/png").unwrap())
        } else if url == "/logo.png" {
            Response::from_data(&include_bytes!("../assets/icono.png")[..])
                .with_header(Header::from_bytes("Content-Type", "image/png").unwrap())
        } else if url == "/" {
            Response::from_string(include_str!("index.html"))
                .with_header(Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap())
        } else {
            let mut cuerpo = String::new();
            let _ = req.as_reader().read_to_string(&mut cuerpo);
            let (codigo, v) = match manejar(&db, req.method(), &url, &cuerpo) {
                Ok(v) => (200, v),
                Err(e) => (400, json!({ "error": e })),
            };
            Response::from_string(v.to_string())
                .with_status_code(codigo)
                .with_header(Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap())
        };
        let _ = req.respond(resp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let f = calcular_dia(d, &[t("08:15"), t("08:16"), t("13:00"), t("14:15"), t("17:05")], Some(&h), hoy, false).unwrap();
        assert_eq!((f.entrada.as_str(), f.salida_comida.as_str(), f.regreso_comida.as_str(), f.salida.as_str()), ("08:15", "13:00", "14:15", "17:05"));
        assert_eq!(f.horas, "7:35");
        assert_eq!(f.incidencias, "Retardo 15 min, Comida excedida 15 min");
        // Dentro de tolerancia, sin incidencias.
        let f = calcular_dia(d, &[t("08:05"), t("13:00"), t("14:00"), t("17:00")], Some(&h), hoy, false).unwrap();
        assert_eq!(f.incidencias, "");
        // No checó comida: se descuenta la hora de comida del horario.
        let f = calcular_dia(d, &[t("08:00"), t("17:00")], Some(&h), hoy, false).unwrap();
        assert_eq!((f.horas.as_str(), f.incidencias.as_str()), ("8:00", "Checadas incompletas"));
        // Falta en día laboral pasado; nada en día futuro.
        assert_eq!(calcular_dia(d, &[], Some(&h), hoy, false).unwrap().incidencias, "Falta");
        assert!(calcular_dia(d, &[], Some(&h), d, false).is_none());
        // Vacaciones: en lugar de falta (también en días futuros); si checó, se calcula normal.
        assert_eq!(calcular_dia(d, &[], Some(&h), d, true).unwrap().incidencias, "Vacaciones");
        assert_eq!(calcular_dia(d, &[t("08:00"), t("13:00"), t("14:00"), t("17:00")], Some(&h), hoy, true).unwrap().incidencias, "");
        let e = Empleado { id: "1".into(), nombre: String::new(), horarios: vec![], horario: None, vacaciones: vec![Vacacion { desde: "2026-12-14".into(), hasta: "2026-12-18".into() }] };
        assert!(e.de_vacaciones(d) && e.de_vacaciones(d + Duration::days(4)) && !e.de_vacaciones(d + Duration::days(5)));
        // Sin comida: 2 checadas, salida anticipada.
        let h2 = Horario { comida_salida: "".into(), comida_entrada: "".into(), ..h };
        let f = calcular_dia(d, &[t("07:55"), t("16:30")], Some(&h2), hoy, false).unwrap();
        assert_eq!(f.incidencias, "Salida anticipada 30 min");
    }

    #[test]
    fn varios_horarios_por_empleado() {
        let h = |id, e: &str, cs: &str, ce: &str, s: &str, dias| Horario {
            id, nombre: String::new(), entrada: e.into(), salida: s.into(), comida_salida: cs.into(), comida_entrada: ce.into(), tolerancia: 10, dias,
        };
        let todos = [h(1, "09:00", "14:00", "16:00", "19:00", vec![1, 2, 3, 4, 5]), h(2, "09:00", "", "", "15:00", vec![6])];
        let e = Empleado { id: "1".into(), nombre: "Jose".into(), horarios: vec![1, 2], horario: None, vacaciones: vec![] };
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let at = |f: &str, s: &str| NaiveDateTime::parse_from_str(&format!("{f} {s}:00"), FMT).unwrap();
        // Viernes 18-dic: horario Lun-Vie, 4 checadas, 8 horas.
        let f = calcular_dia(d("2026-12-18"), &[at("2026-12-18", "09:00"), at("2026-12-18", "14:00"), at("2026-12-18", "16:00"), at("2026-12-18", "19:00")], e.horario_del_dia(&todos, d("2026-12-18")), d("2026-12-31"), false).unwrap();
        assert_eq!((f.horas.as_str(), f.incidencias.as_str()), ("8:00", ""));
        // Sábado 19-dic: horario de sábado, 2 checadas, sale 14:30 -> salida anticipada.
        let f = calcular_dia(d("2026-12-19"), &[at("2026-12-19", "09:05"), at("2026-12-19", "14:30")], e.horario_del_dia(&todos, d("2026-12-19")), d("2026-12-31"), false).unwrap();
        assert_eq!((f.horas.as_str(), f.incidencias.as_str()), ("5:25", "Salida anticipada 30 min"));
        // Jornada corta sin cubrir la comida (caso real 12:15-12:22): no descuenta comida, sin horas negativas.
        let f = calcular_dia(d("2026-12-17"), &[at("2026-12-17", "12:15"), at("2026-12-17", "12:22")], e.horario_del_dia(&todos, d("2026-12-17")), d("2026-12-31"), false).unwrap();
        assert_eq!(f.horas, "0:07");
        // Domingo sin checadas: no es falta.
        assert!(calcular_dia(d("2026-12-20"), &[], e.horario_del_dia(&todos, d("2026-12-20")), d("2026-12-31"), false).is_none());
        // Formato viejo (un solo horario) sigue funcionando.
        let viejo: Empleado = serde_json::from_str(r#"{"id":"1","nombre":"x","horario":2}"#).unwrap();
        assert_eq!(viejo.horario_del_dia(&todos, d("2026-12-19")).unwrap().id, 2);
    }

    #[test]
    fn parametro_query() {
        assert_eq!(query("/api/reporte?desde=2026-01-01&hasta=2026-01-31", "hasta").as_deref(), Some("2026-01-31"));
    }
}
