//! Un servidor web mínimo para hacer de los servicios que usa la app.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

/// Recibe la ruta con sus parámetros y el cuerpo; devuelve el estado y la respuesta.
pub trait Respond: Fn(&str, &[u8]) -> (u16, String) + Send + Sync + 'static {}
impl<F: Fn(&str, &[u8]) -> (u16, String) + Send + Sync + 'static> Respond for F {}

/// Atiende hasta que termina la prueba. Devuelve su dirección.
pub fn start(respond: impl Respond) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("puerto libre");
    let url = format!("http://{}", listener.local_addr().expect("dirección"));
    let respond = Arc::new(respond);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let respond = respond.clone();
            std::thread::spawn(move || serve(&stream, &*respond));
        }
    });
    url
}

fn serve(mut stream: &TcpStream, respond: &impl Respond) {
    let mut reader = BufReader::new(stream.try_clone().expect("conexión"));
    // La conexión se reutiliza: varios pedidos seguidos.
    loop {
        let mut first = String::new();
        if reader.read_line(&mut first).unwrap_or(0) == 0 {
            return;
        }
        let mut length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                break;
            }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        let _ = reader.read_exact(&mut body);
        let (status, answer) = respond(first.split_whitespace().nth(1).unwrap_or("/"), &body);
        let head = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n", answer.len());
        if stream.write_all(format!("{head}{answer}").as_bytes()).is_err() {
            return;
        }
    }
}
