#[cfg(windows)]
mod icon_pixels {
    include!("src/icon_pixels.rs");
}

#[cfg(windows)]
fn encode_ico(sizes: &[u32]) -> Vec<u8> {
    let count = sizes.len();
    let mut images: Vec<(u32, Vec<u8>)> = Vec::with_capacity(count);

    for &size in sizes {
        let rgba = icon_pixels::render_icon_rgba(size);
        let xor_size = (size as usize) * (size as usize) * 4;
        let and_row_bytes = (size as usize).div_ceil(32) * 4;
        let and_size = and_row_bytes * (size as usize);

        let mut bmp = Vec::with_capacity(40 + xor_size + and_size);
        // BITMAPINFOHEADER (40 bytes)
        bmp.extend_from_slice(&40u32.to_le_bytes()); // biSize
        bmp.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
        bmp.extend_from_slice(&((size as i32) * 2).to_le_bytes()); // biHeight (XOR + AND)
        bmp.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        bmp.extend_from_slice(&32u16.to_le_bytes()); // biBitCount (32-bit BGRA)
        bmp.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
        bmp.extend_from_slice(&((xor_size + and_size) as u32).to_le_bytes()); // biSizeImage
        bmp.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
        bmp.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
        bmp.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
        bmp.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

        // Pixel data bottom-up in BGRA order
        for y in (0..size as usize).rev() {
            for x in 0..size as usize {
                let idx = (y * (size as usize) + x) * 4;
                bmp.push(rgba[idx + 2]); // B
                bmp.push(rgba[idx + 1]); // G
                bmp.push(rgba[idx]); // R
                bmp.push(rgba[idx + 3]); // A
            }
        }

        // AND mask bottom-up (bit = 1 where fully transparent)
        for y in (0..size as usize).rev() {
            let mut row = vec![0u8; and_row_bytes];
            for x in 0..size as usize {
                let alpha = rgba[(y * (size as usize) + x) * 4 + 3];
                if alpha == 0 {
                    row[x / 8] |= 0x80 >> (x % 8);
                }
            }
            bmp.extend_from_slice(&row);
        }

        images.push((size, bmp));
    }

    // ICONDIR (6 bytes) + count * ICONDIRENTRY (16 bytes each)
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    out.extend_from_slice(&1u16.to_le_bytes()); // idType = ICO
    out.extend_from_slice(&(count as u16).to_le_bytes()); // idCount

    let mut offset = (6 + count * 16) as u32;
    for (size, bmp) in &images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim); // bWidth
        out.push(dim); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(bmp.len() as u32).to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset = offset.saturating_add(bmp.len() as u32);
    }

    for (_, bmp) in images {
        out.extend_from_slice(&bmp);
    }

    out
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon_pixels.rs");

    #[cfg(windows)]
    {
        let Ok(out_dir) = std::env::var("OUT_DIR") else {
            return;
        };
        let ico_path = std::path::PathBuf::from(out_dir).join("sc25-host-gui.ico");
        let ico_bytes = encode_ico(&[32, 64]);
        if std::fs::write(&ico_path, ico_bytes).is_ok() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon(&ico_path.to_string_lossy());
            res.set("FileDescription", "SC25 Host");
            res.set("ProductName", "SC25 Host");
            res.set("LegalCopyright", "MIT License");
            if let Err(err) = res.compile() {
                println!("cargo:warning=could not embed Windows icon resource: {err}");
            }
        }
    }
}
