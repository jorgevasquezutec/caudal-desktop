//! PDF mínimos con texto en columnas, para probar la lectura de verdad con
//! `pdftotext` sin guardar documentos de nadie.

/// Una página ancha con ese texto en letra de ancho fijo.
pub fn with_text(text: &str) -> Vec<u8> {
    const SIZE: usize = 8;
    let lines: Vec<&str> = text.lines().collect();
    let columns = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    // Courier mide 0.6 de su tamaño; el interlineado deja aire arriba y abajo.
    let (width, height) = (columns * SIZE * 6 / 10 + 80, lines.len() * (SIZE + 4) + 80);
    let mut page: Vec<u8> = format!("BT /F1 {SIZE} Tf {} TL 40 {} Td\n", SIZE + 4, height - 40).into();
    for line in lines {
        page.push(b'(');
        for c in line.chars() {
            if matches!(c, '(' | ')' | '\\') {
                page.push(b'\\');
            }
            // WinAnsi coincide con Latin-1 en las letras del español.
            page.push(u8::try_from(u32::from(c)).unwrap_or(b'?'));
        }
        page.extend(b") Tj T*\n");
    }
    page.extend(b"ET");

    let mut stream: Vec<u8> = format!("<< /Length {} >>\nstream\n", page.len()).into();
    stream.extend(page);
    stream.extend(b"\nendstream");
    let objects: [Vec<u8>; 5] = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>").into(),
        stream,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>".to_vec(),
    ];
    let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).bytes());
        out.extend(body);
        out.extend(b"\nendobj\n");
    }
    let start = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for o in offsets {
        out.extend(format!("{o:010} 00000 n \n").bytes());
    }
    out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n", objects.len() + 1).bytes());
    out
}
