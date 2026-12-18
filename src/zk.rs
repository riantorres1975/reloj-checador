//! Minimal ZKTeco TCP protocol (port 4370). Steren CLK-960 is a ZKTeco OEM.
//! ponytail: only what we need — connect, read users, read attendance logs.
use chrono::{Datelike, NaiveDateTime};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const CMD_CONNECT: u16 = 1000;
const CMD_EXIT: u16 = 1001;
const CMD_ENABLEDEVICE: u16 = 1002;
const CMD_ACK_OK: u16 = 2000;
const CMD_ACK_UNAUTH: u16 = 2005;
const CMD_AUTH: u16 = 1102;
const CMD_GET_FREE_SIZES: u16 = 50;
const CMD_USERTEMP_RRQ: u16 = 9;
const CMD_ATTLOG_RRQ: u16 = 13;
const CMD_PREPARE_DATA: u16 = 1500;
const CMD_DATA: u16 = 1501;
const CMD_FREE_DATA: u16 = 1502;
const CMD_PREPARE_BUFFER: u16 = 1503;
const CMD_READ_BUFFER: u16 = 1504;
const CMD_GET_TIME: u16 = 201;
const CMD_SET_TIME: u16 = 202;
const CMD_REG_EVENT: u16 = 500;
const EF_ATTLOG: u32 = 1;
const FCT_USER: i32 = 5;
const MAX_CHUNK: u32 = 0xFFC0;

pub struct Zk {
    s: TcpStream,
    session: u16,
    reply: u16,
}

#[derive(Clone, Default)]
pub struct User {
    pub uid: u16,
    pub user_id: String,
    pub name: String,
}

type R<T> = Result<T, String>;

/// Topes contra un equipo falso o dañado que anuncie tamaños enormes (agotaría la memoria).
/// Un paquete real trae a lo más ~64 KB; el buffer de checadas de 100 mil registros ronda 2-4 MB.
const MAX_PAQUETE: usize = 1 << 20;
const MAX_BUFFER: usize = 64 << 20;

fn checksum(p: &[u8]) -> u16 {
    // Same arithmetic as the reference implementation (pyzk).
    let max = 65535i64;
    let mut c: i64 = 0;
    for w in p.chunks(2) {
        c += if w.len() == 2 { u16::from_le_bytes([w[0], w[1]]) as i64 } else { w[0] as i64 };
        if c > max {
            c -= max;
        }
    }
    while c > max {
        c -= max;
    }
    c = !c;
    while c < 0 {
        c += max;
    }
    c as u16
}

fn make_commkey(key: u32, session: u16) -> [u8; 4] {
    let k = key.reverse_bits().wrapping_add(session as u32).to_le_bytes();
    let k = [k[0] ^ b'Z', k[1] ^ b'K', k[2] ^ b'S', k[3] ^ b'O'];
    let k = [k[2], k[3], k[0], k[1]];
    let b = 50u8;
    [k[0] ^ b, k[1] ^ b, b, k[3] ^ b]
}

fn encode_time(t: NaiveDateTime) -> u32 {
    use chrono::Timelike;
    let days = ((t.year() as u32 % 100) * 12 + t.month0()) * 31 + t.day0();
    days * 86400 + t.num_seconds_from_midnight()
}

fn decode_time(b: &[u8]) -> Option<NaiveDateTime> {
    let mut t = u32::from_le_bytes(b[..4].try_into().ok()?);
    let sec = t % 60; t /= 60;
    let min = t % 60; t /= 60;
    let hour = t % 24; t /= 24;
    let day = t % 31 + 1; t /= 31;
    let month = t % 12 + 1; t /= 12;
    chrono::NaiveDate::from_ymd_opt(t as i32 + 2000, month, day)?.and_hms_opt(hour, min, sec)
}

/// Aviso de checada en tiempo real: id de texto (24 bytes), estado, tipo y la hora en 6 bytes
/// (año-2000, mes, día, hora, min, seg) al final. CLK-960 manda 32 bytes.
// ponytail: only the text-id format (>= 32 bytes); the old 10/12/14-byte numeric-id events are ignored and caught by the regular download.
fn evento_checada(d: &[u8]) -> Option<(String, NaiveDateTime)> {
    if d.len() < 32 {
        return None;
    }
    let id = cstr(&d[..24]);
    let t = &d[26..32];
    let fecha = chrono::NaiveDate::from_ymd_opt(2000 + t[0] as i32, t[1] as u32, t[2] as u32)?;
    Some((id, fecha.and_hms_opt(t[3] as u32, t[4] as u32, t[5] as u32)?)).filter(|(id, _)| !id.is_empty())
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).trim().to_string()
}

impl Zk {
    pub fn connect(ip: &str, port: u16, password: u32) -> R<Zk> {
        let addr = format!("{ip}:{port}").parse().map_err(|e| format!("IP inválida: {e}"))?;
        let s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|e| format!("No conecta con el checador: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(15))).ok();
        let mut zk = Zk { s, session: 0, reply: 65534 };
        let (cmd, _) = zk.cmd(CMD_CONNECT, &[])?;
        if cmd == CMD_ACK_UNAUTH {
            let (cmd, _) = zk.cmd(CMD_AUTH, &make_commkey(password, zk.session))?;
            if cmd != CMD_ACK_OK {
                return Err("Contraseña de comunicación incorrecta".into());
            }
        } else if cmd != CMD_ACK_OK {
            return Err(format!("El checador rechazó la conexión ({cmd})"));
        }
        Ok(zk)
    }

    fn send(&mut self, cmd: u16, data: &[u8]) -> R<()> {
        let mut buf = Vec::with_capacity(8 + data.len());
        for v in [cmd, 0, self.session, self.reply] {
            buf.extend(v.to_le_bytes());
        }
        buf.extend(data);
        let ck = checksum(&buf);
        self.reply = ((self.reply as u32 + 1) % 65535) as u16;
        buf[2..4].copy_from_slice(&ck.to_le_bytes());
        buf[6..8].copy_from_slice(&self.reply.to_le_bytes());
        self.write_packet(buf)
    }

    fn write_packet(&mut self, buf: Vec<u8>) -> R<()> {
        let mut pkt = vec![0x50, 0x50, 0x82, 0x7d];
        pkt.extend((buf.len() as u32).to_le_bytes());
        pkt.extend(buf);
        self.s.write_all(&pkt).map_err(|e| e.to_string())
    }

    fn recv(&mut self) -> R<(u16, Vec<u8>)> {
        let mut h = [0u8; 8];
        self.s.read_exact(&mut h).map_err(|e| format!("Sin respuesta del checador: {e}"))?;
        if h[..4] != [0x50, 0x50, 0x82, 0x7d] {
            return Err("Respuesta inválida del checador".into());
        }
        let len = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
        if len > MAX_PAQUETE {
            return Err("Paquete demasiado grande del checador".into());
        }
        let mut b = vec![0u8; len];
        self.s.read_exact(&mut b).map_err(|e| e.to_string())?;
        if len < 8 {
            return Err("Paquete corto".into());
        }
        let cmd = u16::from_le_bytes([b[0], b[1]]);
        self.session = u16::from_le_bytes([b[4], b[5]]);
        self.reply = u16::from_le_bytes([b[6], b[7]]);
        Ok((cmd, b[8..].to_vec()))
    }

    fn cmd(&mut self, cmd: u16, data: &[u8]) -> R<(u16, Vec<u8>)> {
        self.send(cmd, data)?;
        self.recv()
    }

    /// Tiempo real: el reloj avisa cada checada por esta conexión. Llama `f(id, hora)` por cada una.
    /// Regresa (con Err) cuando se corta la conexión o el reloj deja de responder; el que llama reconecta.
    pub fn escuchar(&mut self, espera: Duration, mut f: impl FnMut(String, NaiveDateTime)) -> R<()> {
        let (c, _) = self.cmd(CMD_REG_EVENT, &EF_ATTLOG.to_le_bytes())?;
        if c != CMD_ACK_OK {
            return Err(format!("El checador no acepta tiempo real ({c})"));
        }
        self.s.set_read_timeout(Some(espera)).ok();
        let mut sin_respuesta = false;
        loop {
            // Sin avisos en `espera`: se pregunta la hora por esta misma conexión para saber si sigue viva
            // (reconectar implica descargar y el CLK-960 se queda 10 a 15 s en "Procesando"). Si tampoco contesta, se corta.
            let mut b = [0u8; 1];
            match self.s.peek(&mut b) {
                Ok(0) => return Err("El checador cerró la conexión".into()),
                Ok(_) => {}
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    if sin_respuesta {
                        return Err("El checador dejó de responder".into());
                    }
                    sin_respuesta = true;
                    self.send(CMD_GET_TIME, &[])?;
                    continue;
                }
                Err(e) => return Err(e.to_string()),
            }
            sin_respuesta = false;
            // El aviso trae su propia sesión: se conserva la nuestra para el ACK.
            let session = self.session;
            let (cmd, data) = self.recv()?;
            let rep = self.reply;
            self.session = session;
            if cmd != CMD_REG_EVENT {
                continue;
            }
            let mut ack = vec![];
            for v in [CMD_ACK_OK, 0, self.session, rep] {
                ack.extend(v.to_le_bytes());
            }
            let ck = checksum(&ack);
            ack[2..4].copy_from_slice(&ck.to_le_bytes());
            self.write_packet(ack)?;
            if let Some((id, t)) = evento_checada(&data) {
                f(id, t);
            }
        }
    }

    /// Reads a data block; the device either sends it inline or announces a size to read in chunks.
    fn read_buffer(&mut self, command: u16, fct: i32) -> R<Vec<u8>> {
        let mut req = vec![1u8];
        req.extend((command as i16).to_le_bytes());
        req.extend(fct.to_le_bytes());
        req.extend(0i32.to_le_bytes());
        let (cmd, data) = self.cmd(CMD_PREPARE_BUFFER, &req)?;
        if cmd == CMD_DATA {
            self.habilitar();
            return Ok(data);
        }
        if data.len() < 5 {
            return Err(format!("Respuesta inesperada ({cmd})"));
        }
        let size = u32::from_le_bytes(data[1..5].try_into().unwrap());
        if size as usize > MAX_BUFFER {
            return Err("El checador anunció demasiados datos".into());
        }
        let mut out = Vec::with_capacity(size as usize);
        // CLK-960 sends at most 4096 bytes per read even if asked for more: continue from what arrived.
        while (out.len() as u32) < size {
            let start = out.len() as u32;
            let n = MAX_CHUNK.min(size - start);
            let mut req = (start as i32).to_le_bytes().to_vec();
            req.extend((n as i32).to_le_bytes());
            let (cmd, data) = self.cmd(CMD_READ_BUFFER, &req)?;
            match cmd {
                CMD_DATA => out.extend(data),
                CMD_PREPARE_DATA => loop {
                    let (cmd, data) = self.recv()?;
                    match cmd {
                        CMD_DATA if out.len() + data.len() <= size as usize => out.extend(data),
                        CMD_DATA => return Err("El checador envió más datos de los anunciados".into()),
                        CMD_ACK_OK => break,
                        c => return Err(format!("Respuesta inesperada ({c})")),
                    }
                },
                c => return Err(format!("Respuesta inesperada ({c})")),
            }
            if out.len() > size as usize {
                return Err("El checador envió más datos de los anunciados".into());
            }
            if out.len() as u32 == start {
                return Err("El checador no envió datos".into());
            }
        }
        self.cmd(CMD_FREE_DATA, &[])?;
        self.habilitar();
        Ok(out)
    }

    /// Tras una descarga el CLK-960 se queda en "Sincronizando" (sin avisos de tiempo real) hasta recibir ENABLEDEVICE.
    fn habilitar(&mut self) {
        let _ = self.cmd(CMD_ENABLEDEVICE, &[]);
    }

    /// (users, attendance records) counts, or (0, 0) if the firmware doesn't report them (CLK-960 answers 4 zero bytes).
    fn sizes(&mut self) -> R<(usize, usize)> {
        let (_, d) = self.cmd(CMD_GET_FREE_SIZES, &[])?;
        if d.len() < 80 {
            return Ok((0, 0));
        }
        let f = |i: usize| i32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap()).max(0) as usize;
        Ok((f(4), f(8)))
    }

    pub fn time(&mut self) -> R<NaiveDateTime> {
        // CLK-960: right after another session it sometimes answers ACK with no data; asking again works.
        for _ in 0..3 {
            let (_, d) = self.cmd(CMD_GET_TIME, &[])?;
            if let Some(t) = d.get(..4).and_then(decode_time) {
                return Ok(t);
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        Err("No se pudo leer la hora del checador; intente de nuevo".into())
    }

    /// The only write command: sets the device clock (clocks drift a few minutes a month).
    pub fn set_time(&mut self, t: NaiveDateTime) -> R<()> {
        let (cmd, _) = self.cmd(CMD_SET_TIME, &encode_time(t).to_le_bytes())?;
        if cmd != CMD_ACK_OK {
            return Err(format!("El checador no aceptó la hora ({cmd})"));
        }
        Ok(())
    }

    pub fn users(&mut self) -> R<Vec<User>> {
        let (count, _) = self.sizes()?;
        let d = self.read_buffer(CMD_USERTEMP_RRQ, FCT_USER)?;
        if d.len() <= 4 {
            return Ok(vec![]);
        }
        let d = &d[4..];
        let size = record_size(d, count, &[72, 28], |u, s| s == 28 || texto(&u[48..72]))
            .ok_or_else(|| format!("Formato de usuarios desconocido ({} bytes)", d.len()))?;
        Ok(d.chunks_exact(size).map(|u| {
            let uid = u16::from_le_bytes([u[0], u[1]]);
            match size {
                72 => User { uid, name: cstr(&u[11..35]), user_id: cstr(&u[48..72]) },
                _ => User { uid, name: cstr(&u[8..16]), user_id: u32::from_le_bytes(u[24..28].try_into().unwrap()).to_string() },
            }
        }).collect())
    }

    /// `users` maps the internal uid to the user id for firmwares with 8-byte records.
    /// Checadas sin interpretar: (conteo que informa el reloj, registros sin los 4 bytes de tamaño).
    pub fn attendance_raw(&mut self) -> R<(usize, Vec<u8>)> {
        let (_, count) = self.sizes()?;
        let d = self.read_buffer(CMD_ATTLOG_RRQ, 0)?;
        Ok((count, d.get(4..).unwrap_or_default().to_vec()))
    }
}

/// ¿Todos los registros son CLK-960 de usuarios en `users`? Si no, hay que volver a leer los usuarios del reloj
/// (leerlos deja al CLK-960 un rato en "Procesando", así que el programa los guarda y solo relee si hace falta).
pub fn conocidos(d: &[u8], users: &[User]) -> bool {
    d.is_empty() || (d.len() % 22 == 0 && clk960(d, users).len() == d.len() / 22)
}

/// Attendance buffer (after its 4-byte size) -> (user id, time).
pub fn parse_attendance(d: &[u8], count: usize, users: &[User]) -> R<Vec<(String, NaiveDateTime)>> {
    // CLK-960 primero: no informa el conteo (CMD_GET_FREE_SIZES responde vacío), y 4 registros de 22 bytes
    // (88) también "caben" como 11 de 8: se leía basura. Si todo el buffer son registros CLK-960 válidos
    // (de usuarios conocidos), o trae el bloque de huella "SS21", es CLK-960.
    if d.is_empty() {
        return Ok(vec![]);
    }
    let v = clk960(d, users);
    if (!d.is_empty() && d.len() % 22 == 0 && v.len() == d.len() / 22) || (d.len() > 12 && &d[8..12] == b"SS21") {
        return Ok(v);
    }
    let size = record_size(d, count, &[40, 16, 8], |r, s| match s {
        40 => texto(&r[2..26]) && fecha_ok(&r[27..31]),
        16 => fecha_ok(&r[4..8]),
        _ => fecha_ok(&r[3..7]),
    });
    let Some(size) = size else {
        // CLK-960 con algún registro que no se reconoció (usuario borrado del reloj, por ejemplo).
        if !v.is_empty() {
            return Ok(v);
        }
        return Err(format!("Formato de checadas desconocido ({} bytes)", d.len()));
    };
    Ok(d.chunks_exact(size).filter_map(|r| match size {
        40 => Some((cstr(&r[2..26]), decode_time(&r[27..31])?)),
        16 => Some((u32::from_le_bytes(r[..4].try_into().ok()?).to_string(), decode_time(&r[4..8])?)),
        _ => {
            let uid = u16::from_le_bytes([r[0], r[1]]);
            let id = users.iter().find(|u| u.uid == uid).map_or(uid.to_string(), |u| u.user_id.clone());
            Some((id, decode_time(&r[3..7])?))
        }
    }).collect())
}

/// CLK-960 fw 6.60: the attendance buffer comes in pages; each page is a fingerprint-template block
/// ("SS21") followed by 22-byte records and zero padding. Record: uid u16, user id text @2..12,
/// verify u8 @12, time u32 @13, 5 zero bytes. Scan the whole buffer for valid records.
// ponytail: layout reverse-engineered from one device; a record must match a known user (uid + id text) to count.
fn clk960(d: &[u8], users: &[User]) -> Vec<(String, NaiveDateTime)> {
    let mut out = vec![];
    let mut i = 0;
    while i + 22 <= d.len() {
        let r = &d[i..i + 22];
        let uid = u16::from_le_bytes([r[0], r[1]]);
        let id = cstr(&r[2..12]);
        let valido = r[17..22] == [0; 5]
            && texto(&r[2..12])
            && users.iter().any(|u| u.uid == uid && u.user_id == id);
        if let (true, Some(t)) = (valido, decode_time(&r[13..17]).filter(|t| (2020..2100).contains(&t.year()))) {
            out.push((id, t));
            i += 22;
        } else {
            i += 1;
        }
    }
    out
}

/// Record size: the device's count when it reports one, else the first candidate that fits and parses.
fn record_size(d: &[u8], count: usize, cands: &[usize], ok: impl Fn(&[u8], usize) -> bool) -> Option<usize> {
    if count > 0 && d.len() % count == 0 && cands.contains(&(d.len() / count)) {
        return Some(d.len() / count);
    }
    cands.iter().copied().find(|&s| d.len() % s == 0 && d.chunks_exact(s).all(|r| ok(r, s)))
}

/// Non-empty printable ASCII up to the first NUL.
fn texto(b: &[u8]) -> bool {
    let t = &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())];
    !t.is_empty() && t.iter().all(|c| c.is_ascii_graphic() || *c == b' ')
}

fn fecha_ok(b: &[u8]) -> bool {
    decode_time(b).map_or(false, |t| t.year() < 2100)
}

impl Drop for Zk {
    fn drop(&mut self) {
        // También al salir por un error a media descarga, para no dejar el reloj en "Sincronizando".
        // Se espera la respuesta de cada orden: si se cierra sin esperarla, el CLK-960 se queda ~30 s en "Procesando".
        self.s.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let _ = self.cmd(CMD_ENABLEDEVICE, &[]);
        let _ = self.cmd(CMD_EXIT, &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(y: u32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> [u8; 4] {
        ((((((y - 2000) * 12 + mo - 1) * 31 + d - 1) * 24 + h) * 60 + mi) * 60 + s).to_le_bytes()
    }

    #[test]
    fn evento_tiempo_real_clk960() {
        // Aviso real del CLK-960 al checar el ID 1 (2026-12-17 16:29:48).
        let hex = "3100000009000000a03f000000000000000000000000000001001a0c11101d30";
        let d: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        let (id, t) = evento_checada(&d).unwrap();
        assert_eq!((id.as_str(), t.to_string().as_str()), ("1", "2026-12-17 16:29:48"));
        assert!(evento_checada(&d[..12]).is_none());
    }

    #[test]
    fn hora_ida_y_vuelta() {
        let t = NaiveDateTime::parse_from_str("2026-12-17 12:22:19", "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!(encode_time(t), 0x33a6817b); // same bytes the device sent for that punch
        assert_eq!(decode_time(&encode_time(t).to_le_bytes()), Some(t));
    }

    #[test]
    fn checadas_clk960() {
        // Real bytes from the device (template header, padding, 2 records), after the 4-byte size.
        let hex = |s: &str| s.split(' ').map(|b| u8::from_str_radix(b, 16).unwrap()).collect::<Vec<u8>>();
        let mut d = hex("66 04 01 00 00 01 4d 23 53 53 32 31");
        d.resize(1670, 0);
        d.extend(hex("01 00 31 00 00 00 09 00 00 00 a0 00 01 e9 7f a6 33 00 00 00 00 00"));
        d.extend(hex("01 00 31 00 00 00 09 00 00 00 a0 00 01 7b 81 a6 33 00 00 00 00 00"));
        let users = [User { uid: 1, user_id: "1".into(), name: "Jose".into() }];
        let r: Vec<String> = clk960(&d, &users).iter().map(|(id, t)| format!("{id} {t}")).collect();
        assert_eq!(r, ["1 2026-12-17 12:15:37", "1 2026-12-17 12:22:19"]);
        d.truncate(1670); // empty log: template only
        assert!(clk960(&d, &users).is_empty());
        // Varias páginas (como manda el reloj con más checadas): huella, registros, relleno, otra huella, más registros.
        let mut d = hex("66 04 01 00 00 01 4d 23 53 53 32 31");
        d.resize(1670, 0x5a); // bytes de huella (no ceros)
        d.extend(hex("01 00 31 00 00 00 09 00 00 00 a0 00 01 e9 7f a6 33 00 00 00 00 00"));
        d.extend(hex("02 00 32 00 00 00 09 00 00 00 d0 00 01 42 83 a6 33 00 00 00 00 00"));
        d.resize(1760, 0);
        d.extend(hex("66 04 02 00 00 01 4d 23 53 53 32 31"));
        d.resize(3400, 0x5a);
        d.extend(hex("01 00 31 00 00 00 09 00 00 00 a0 00 01 62 c4 a6 33 00 00 00 00 00"));
        let users = [User { uid: 1, user_id: "1".into(), name: String::new() }, User { uid: 2, user_id: "2".into(), name: String::new() }];
        let r: Vec<String> = clk960(&d, &users).iter().map(|(id, t)| format!("{id} {t}")).collect();
        assert_eq!(r, ["1 2026-12-17 12:15:37", "2 2026-12-17 12:29:54", "1 2026-12-17 17:07:46"]);
        // Tras borrar las checadas el reloj manda solo registros de 22 bytes, sin bloque de huella (66 bytes = 3).
        let mut d = hex("01 00 31 00 00 00 09 00 00 00 a0 00 01 e9 7f a6 33 00 00 00 00 00");
        d.extend(hex("02 00 32 00 00 00 09 00 00 00 d0 00 01 42 83 a6 33 00 00 00 00 00"));
        d.extend(hex("01 00 31 00 00 00 09 00 00 00 a0 00 01 62 c4 a6 33 00 00 00 00 00"));
        assert_eq!(parse_attendance(&d, 3, &users).unwrap().len(), 3);
        // Bytes reales del 18-dic: 4 registros (88 bytes, múltiplo de 8) y el reloj no da el conteo (0).
        let d4 = hex("01 00 31 00 00 00 09 00 00 00 a0 00 01 36 a5 a7 33 00 00 00 00 00 02 00 32 00 00 00 09 00 00 00 d0 00 01 41 a5 a7 33 00 00 00 00 00 \
                      03 00 36 00 00 00 09 00 00 00 60 00 01 47 c0 a7 33 00 00 00 00 00 01 00 31 00 00 00 09 00 00 00 a0 00 01 18 ea a7 33 00 00 00 00 00");
        let u3 = [User { uid: 1, user_id: "1".into(), name: String::new() }, User { uid: 2, user_id: "2".into(), name: String::new() }, User { uid: 3, user_id: "6".into(), name: String::new() }];
        let r: Vec<String> = parse_attendance(&d4, 0, &u3).unwrap().iter().map(|(id, t)| format!("{id} {t}")).collect();
        assert_eq!(r, ["1 2026-12-18 09:07:02", "2 2026-12-18 09:07:13", "6 2026-12-18 11:02:31", "1 2026-12-18 14:00:56"]);
        // Usuarios guardados: sirven si todos los registros son suyos; con uno desconocido hay que releer.
        assert!(conocidos(&d4, &u3) && conocidos(&[], &[]));
        assert!(!conocidos(&d4, &u3[..2]));
        // 8 registros = 176 bytes, múltiplo de 8 y 16: el conteo del reloj decide que son de 22.
        let d8: Vec<u8> = d.iter().copied().cycle().take(22 * 8).collect();
        assert_eq!(parse_attendance(&d8, 8, &users).unwrap().len(), 8);
    }

    #[test]
    fn detecta_tamano_de_checadas() {
        // Dos registros de 40 bytes (80 bytes también es múltiplo de 16 y 8: debe elegir 40).
        let mut d = vec![];
        for id in [b"02", b"05"] {
            let mut r = [0u8; 40];
            r[2..4].copy_from_slice(id);
            r[27..31].copy_from_slice(&enc(2026, 12, 16, 8, 3, 0));
            d.extend(r);
        }
        let ok = |r: &[u8], s: usize| match s {
            40 => texto(&r[2..26]) && fecha_ok(&r[27..31]),
            16 => fecha_ok(&r[4..8]),
            _ => fecha_ok(&r[3..7]),
        };
        assert_eq!(record_size(&d, 0, &[40, 16, 8], ok), Some(40));
        assert_eq!(decode_time(&d[27..31]).unwrap().to_string(), "2026-12-16 08:03:00");
        assert_eq!(record_size(&d, 2, &[40, 16, 8], ok), Some(40));
        assert_eq!(record_size(&d[..30], 0, &[40, 16, 8], ok), None);
    }
}
