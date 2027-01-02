use super::*;
use std::io::Write;
use tempfile::NamedTempFile;
use ::zip::write::{SimpleFileOptions, ZipWriter};
use ::zip::CompressionMethod;
use lopdf::dictionary;

fn create_test_zip() -> NamedTempFile {
    let temp_file = NamedTempFile::new().unwrap();
    let file = File::create(temp_file.path()).unwrap();
    let mut zip_writer = ZipWriter::new(file);

    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated);

    let img = DynamicImage::new_rgb8(10, 10);
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .unwrap();

    zip_writer.start_file("page01.png", options).unwrap();
    zip_writer.write_all(&png_bytes).unwrap();

    zip_writer.start_file("page02.png", options).unwrap();
    zip_writer.write_all(&png_bytes).unwrap();

    zip_writer.start_file("__MACOSX/._page01.png", options).unwrap();
    zip_writer.write_all(b"dummy").unwrap();

    zip_writer.start_file("readme.txt", options).unwrap();
    zip_writer.write_all(b"test").unwrap();

    zip_writer.finish().unwrap();
    temp_file
}

fn create_stored_zip_with_entries(entries: &[(&str, &[u8])]) -> NamedTempFile {
    let temp_file = NamedTempFile::new().unwrap();
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut zip = ZipWriter::new(File::create(temp_file.path()).unwrap());
    for &(name, data) in entries {
        zip.start_file(name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    temp_file
}

fn save_single_image_pdf(path: &Path, img_stream: lopdf::Stream) {
    let mut doc = lopdf::Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let img_id = doc.add_object(img_stream);
    let page_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => lopdf::dictionary! {
            "XObject" => lopdf::dictionary! { "Im0" => img_id },
        },
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });
    doc.set_object(
        pages_id,
        lopdf::dictionary! {
            "Type" => "Pages",
            "Count" => 1i64,
            "Kids" => vec![page_id.into()],
        },
    );
    let catalog_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(path).unwrap();
}

fn create_deflated_zero_zip(size_mb: usize) -> tempfile::TempPath {
    let temp_file = NamedTempFile::new().unwrap();
    let file = File::create(temp_file.path()).unwrap();
    let mut zip_writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    zip_writer.start_file("001.png", options).unwrap();
    let zeroes = vec![0u8; 1024 * 1024];
    for _ in 0..size_mb {
        zip_writer.write_all(&zeroes).unwrap();
    }
    zip_writer.finish().unwrap();
    temp_file.into_temp_path()
}


mod animated;
mod pdf;
mod sevenz_video;
mod webp;
mod zip_epub;

use animated::build_test_animated_webp;
use webp::{build_vp8x_payload, build_webp_riff, encode_test_webp_rgba, extract_vp8l_payload};
