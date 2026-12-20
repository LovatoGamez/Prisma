# Prisma — visor de imágenes portable y de código abierto (Windows)

Un solo `.exe` escrito en Rust, sin instalador, sin registro, sin telemetría.
Los ajustes se guardan en `prisma-settings.json`, junto al ejecutable.

## Formatos

| Tipo | Formatos |
|---|---|
| Raster | PNG, APNG, JPEG, GIF, WebP, BMP, TIFF, ICO, TGA, PNM (PBM/PGM/PPM/PAM), QOI, HDR, EXR, DDS |
| Animados | GIF, APNG, WebP animado |
| Vectoriales | SVG, SVGZ (se re-rasterizan nítidos al hacer zoom) |
| Diseño | PSD (imagen compuesta), AI (con compatibilidad PDF), PDF (multipágina) |

Orientación EXIF aplicada automáticamente; panel de información con datos EXIF.

## Compilar

### Opción A: sin instalar nada (GitHub Actions)
1. Sube esta carpeta a un repositorio de GitHub.
2. Pestaña **Actions → build-windows → Run workflow**.
3. Descarga el artefacto `Prisma-portable-win-x64.zip` (incluye `prisma.exe` y `pdfium.dll`).

### Opción B: en tu PC
1. Instala Rust desde https://rustup.rs (y "Build Tools for Visual Studio" con el componente *C++*).
2. En esta carpeta: `cargo build --release`
3. El ejecutable queda en `target\release\prisma.exe`.

Si tu equipo no tiene OpenGL (algunas máquinas virtuales):
`cargo build --release --no-default-features --features wgpu`

## Soporte de .ai y .pdf (PDFium)

Los `.ai` modernos son PDF por dentro, y se renderizan con PDFium.
Descarga `pdfium-win-x64.tgz` de https://github.com/bblanchon/pdfium-binaries/releases
y copia `bin\pdfium.dll` **junto a `prisma.exe`** (el workflow de Actions ya lo hace).
Sin `pdfium.dll`, todo lo demás funciona y solo .ai/.pdf muestran un aviso.

Limitaciones conocidas:
- `.ai` antiguos (PostScript/EPS, sin «Crear archivo compatible con PDF») no se pueden abrir.
- PSD: se muestra la imagen compuesta; requiere que el archivo se guardara con «Maximizar compatibilidad».

## Uso

Arrastra un archivo a la ventana, usa «Abrir con…» desde el Explorador, o `prisma.exe ruta\imagen.png`.
Pulsa **F1** para ver todos los atajos.

| Tecla | Acción |
|---|---|
| ← → / Espacio / Retroceso | Anterior / siguiente |
| Rueda / arrastrar / doble clic | Zoom al cursor / mover / Ajustar ↔ 100 % |
| 0 · 1 · + · − | Ajustar · tamaño real · zoom |
| R · Mayús+R · H | Girar · girar inverso · espejo |
| B | Fondo oscuro / claro / cuadros |
| I | Información y EXIF |
| S · P | Presentación · pausar animación |
| Re Pág / Av Pág | Páginas de PDF/AI |
| F / F11 · T | Pantalla completa · ocultar barras |
| Ctrl+S | Guardar como PNG/JPG/WebP/BMP |
| E · Ctrl+Mayús+C | Mostrar en Explorador · copiar ruta |
| Supr | Enviar a la papelera |

## Hoja de ruta

HEIC/AVIF, JPEG XL, RAW de cámara, gestión de color ICC, tira de miniaturas, asociación de archivos desde la app.

## Licencia

MIT. Usa resvg (MPL-2.0), PDFium (BSD-3), egui, image y otros crates de código abierto.
