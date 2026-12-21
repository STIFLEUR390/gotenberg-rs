//! Stamps, watermarks and their shared page placement code.

use lopdf::{
    Dictionary, Document, Object, ObjectId, Stream,
    content::{Content, Operation},
    dictionary,
};

use super::ops::{ensure_pdf_uploads, field_f64, field_i64, field_str, reject_options};
use super::{
    MAX_TREE_DEPTH, OwnedRequest, all_pages, load_document, output_name, pages, save_document,
};
use crate::{api::output::Output, error::Error};

#[derive(Debug, Clone, Copy)]
pub(super) enum Position {
    Center,
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
    None,
}

impl Position {
    pub(super) fn parse(raw: Option<&str>) -> Result<Self, Error> {
        let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
            return Ok(Self::None);
        };
        match raw {
            "center" => Ok(Self::Center),
            "top-left" => Ok(Self::TopLeft),
            "top" => Ok(Self::Top),
            "top-right" => Ok(Self::TopRight),
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "bottom-left" => Ok(Self::BottomLeft),
            "bottom" => Ok(Self::Bottom),
            "bottom-right" => Ok(Self::BottomRight),
            other => Err(Error::BadRequest(format!(
                "Invalid form data: form field 'position' is invalid (got '{other}', want center, \
                 top-left, top, top-right, left, right, bottom-left, bottom or bottom-right)"
            ))),
        }
    }
}

fn position_xy(
    position: Position,
    page_w: f32,
    page_h: f32,
    item_w: f32,
    item_h: f32,
    dx: f32,
    dy: f32,
) -> (f32, f32) {
    let (x, y) = match position {
        Position::None => return (dx, dy),
        Position::Center => ((page_w - item_w) / 2.0, (page_h - item_h) / 2.0),
        Position::TopLeft => (0.0, page_h - item_h),
        Position::Top => ((page_w - item_w) / 2.0, page_h - item_h),
        Position::TopRight => (page_w - item_w, page_h - item_h),
        Position::Left => (0.0, (page_h - item_h) / 2.0),
        Position::Right => (page_w - item_w, (page_h - item_h) / 2.0),
        Position::BottomLeft => (0.0, 0.0),
        Position::Bottom => ((page_w - item_w) / 2.0, 0.0),
        Position::BottomRight => (page_w - item_w, 0.0),
    };
    (x + dx, y + dy)
}

fn page_box(doc: &Document, page_id: ObjectId) -> (f32, f32, [f32; 4]) {
    let mut current = Some(page_id);
    let mut depth = 0;
    while let Some(id) = current {
        if depth >= MAX_TREE_DEPTH {
            break;
        }
        depth += 1;
        let Ok(dict) = doc.get_dictionary(id) else {
            break;
        };
        if let Ok(rect) = dict.get(b"MediaBox")
            && let Ok(array) = rect.as_array()
            && array.len() == 4
        {
            let num = |object: &Object| match object {
                Object::Integer(value) => *value as f32,
                Object::Real(value) => *value,
                _ => 0.0,
            };
            let values = [
                num(&array[0]),
                num(&array[1]),
                num(&array[2]),
                num(&array[3]),
            ];
            return (
                (values[2] - values[0]).abs(),
                (values[3] - values[1]).abs(),
                values,
            );
        }
        current = dict.get(b"Parent").and_then(Object::as_reference).ok();
    }
    (595.0, 842.0, [0.0, 0.0, 595.0, 842.0])
}

fn add_resource(
    doc: &mut Document,
    page_id: ObjectId,
    category: &[u8],
    name: &str,
    id: ObjectId,
) -> Result<(), Error> {
    let resources = doc
        .get_or_create_resources(page_id)
        .map_err(|e| Error::Internal(format!("cannot read page resources: {e}")))?
        .as_dict()
        .map_err(|e| Error::Internal(format!("page resources are not a dictionary: {e}")))?
        .clone();
    if let Ok(Object::Reference(category_id)) = resources.get(category).cloned() {
        doc.get_object_mut(category_id)
            .and_then(Object::as_dict_mut)
            .map_err(|e| Error::Internal(format!("cannot update page resources: {e}")))?
            .set(name, Object::Reference(id));
    } else {
        let mut resources = resources;
        let mut category_dict = match resources.get(category) {
            Ok(Object::Dictionary(dict)) => dict.clone(),
            _ => Dictionary::new(),
        };
        category_dict.set(name, Object::Reference(id));
        resources.set(category, Object::Dictionary(category_dict));
        *doc.get_or_create_resources(page_id)
            .and_then(Object::as_dict_mut)
            .map_err(|e| Error::Internal(format!("cannot update page resources: {e}")))? =
            resources;
    }
    Ok(())
}

fn add_opacity_state(doc: &mut Document, opacity: f32) -> Result<ObjectId, Error> {
    let dict = dictionary! {
        "Type" => Object::Name(b"ExtGState".to_vec()),
        "ca" => Object::Real(opacity),
        "CA" => Object::Real(opacity),
    };
    doc.try_add_object(Object::Dictionary(dict))
        .map_err(|e| Error::Internal(format!("cannot add an opacity state: {e}")))
}

fn parse_color(raw: Option<&str>) -> Result<[f32; 3], Error> {
    let raw = raw
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("#000000");
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field 'color' is invalid (got '{raw}', want #rrggbb)"
        )));
    }
    let parse = |start: usize| -> f32 {
        u8::from_str_radix(&hex[start..start + 2], 16).unwrap_or(0) as f32 / 255.0
    };
    Ok([parse(0), parse(2), parse(4)])
}

fn validate_opacity(opacity: f32) -> Result<(), Error> {
    if !(0.0..=1.0).contains(&opacity) {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field 'opacity' is invalid (got {opacity}, want a number between 0 and 1)"
        )));
    }
    Ok(())
}

fn standard_fonts() -> [&'static str; 14] {
    [
        "Helvetica",
        "Helvetica-Bold",
        "Helvetica-Oblique",
        "Helvetica-BoldOblique",
        "Times-Roman",
        "Times-Bold",
        "Times-Italic",
        "Times-BoldItalic",
        "Courier",
        "Courier-Bold",
        "Courier-Oblique",
        "Courier-BoldOblique",
        "Symbol",
        "ZapfDingbats",
    ]
}

#[derive(Debug, Clone)]
pub(super) struct StampText {
    pub(super) text: String,
    pub(super) pages: Option<String>,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) position: Position,
    pub(super) font_size: f32,
    pub(super) font: String,
    pub(super) color: [f32; 3],
    pub(super) opacity: f32,
    pub(super) rotation: f32,
}

impl StampText {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        text: String,
        pages: Option<String>,
        x: Option<f64>,
        y: Option<f64>,
        position: Option<&str>,
        font_size: Option<f64>,
        font: Option<&str>,
        color: Option<&str>,
        opacity: Option<f64>,
        rotation: Option<f64>,
    ) -> Result<Self, Error> {
        Ok(Self {
            text,
            pages,
            x: x.unwrap_or(0.0) as f32,
            y: y.unwrap_or(0.0) as f32,
            position: Position::parse(position)?,
            font_size: font_size.unwrap_or(12.0) as f32,
            font: font.unwrap_or("Helvetica").to_string(),
            color: parse_color(color)?,
            opacity: opacity.unwrap_or(0.0) as f32,
            rotation: rotation.unwrap_or(0.0) as f32,
        })
    }

    pub(super) fn validate(&self) -> Result<(), Error> {
        if self.text.is_empty() {
            return Err(Error::BadRequest(
                "Invalid form data: form field 'text' must not be empty".into(),
            ));
        }
        if self.font_size <= 0.0 {
            return Err(Error::BadRequest(
                "Invalid form data: form field 'fontSize' must be greater than 0".into(),
            ));
        }
        if !standard_fonts().contains(&self.font.as_str()) {
            return Err(Error::BadRequest(format!(
                "Invalid form data: form field 'font' is invalid (got '{}', want one of the 14 standard PDF fonts)",
                self.font
            )));
        }
        validate_opacity(self.opacity)
    }
}

#[derive(Debug, Clone)]
pub(super) struct StampImage {
    pub(super) pages: Option<String>,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) position: Position,
    pub(super) width: Option<f32>,
    pub(super) height: Option<f32>,
    pub(super) opacity: f32,
    pub(super) rotation: f32,
}

impl StampImage {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        _image: String,
        pages: Option<String>,
        x: Option<f64>,
        y: Option<f64>,
        position: Option<&str>,
        width: Option<f64>,
        height: Option<f64>,
        opacity: Option<f64>,
        rotation: Option<f64>,
    ) -> Result<Self, Error> {
        Ok(Self {
            pages,
            x: x.unwrap_or(0.0) as f32,
            y: y.unwrap_or(0.0) as f32,
            position: Position::parse(position)?,
            width: width.map(|value| value as f32),
            height: height.map(|value| value as f32),
            opacity: opacity.unwrap_or(0.0) as f32,
            rotation: rotation.unwrap_or(0.0) as f32,
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct StampPdf {
    pub(super) source_page: u32,
    pub(super) pages: Option<String>,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) position: Position,
    pub(super) scale: f32,
    pub(super) opacity: f32,
    pub(super) rotation: f32,
}

impl StampPdf {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        _source: String,
        source_page: u32,
        pages: Option<String>,
        x: Option<f64>,
        y: Option<f64>,
        position: Option<&str>,
        scale: Option<f64>,
        opacity: Option<f64>,
        rotation: Option<f64>,
    ) -> Result<Self, Error> {
        Ok(Self {
            source_page,
            pages,
            x: x.unwrap_or(0.0) as f32,
            y: y.unwrap_or(0.0) as f32,
            position: Position::parse(position)?,
            scale: scale.unwrap_or(1.0) as f32,
            opacity: opacity.unwrap_or(0.0) as f32,
            rotation: rotation.unwrap_or(0.0) as f32,
        })
    }
}

fn target_pages(doc: &Document, spec: Option<&str>) -> Result<Vec<u32>, Error> {
    let count = doc.get_pages().len() as u32;
    match spec.map(str::trim).filter(|value| !value.is_empty()) {
        Some(spec) => pages::parse(spec, count).map_err(|err| {
            Error::BadRequest(format!(
                "Invalid form data: form field 'pages' is invalid ({err})"
            ))
        }),
        None => Ok(all_pages(count)),
    }
}

pub(super) fn stamp_text_document(doc: &mut Document, stamp: &StampText) -> Result<(), Error> {
    stamp.validate()?;
    let selected = target_pages(doc, stamp.pages.as_deref())?;
    let font_id = doc
        .try_add_object(Object::Dictionary(dictionary! {
            "Type" => Object::Name(b"Font".to_vec()),
            "Subtype" => Object::Name(b"Type1".to_vec()),
            "BaseFont" => Object::Name(stamp.font.as_bytes().to_vec()),
        }))
        .map_err(|e| Error::Internal(format!("cannot add the stamp font: {e}")))?;
    let font_name = format!("GTF{}", font_id.0);
    let gs_id = if stamp.opacity > 0.0 && stamp.opacity < 1.0 {
        Some(add_opacity_state(doc, stamp.opacity)?)
    } else {
        None
    };
    let gs_name = gs_id.map(|id| format!("GTGS{}", id.0));
    let text_width = stamp.font_size * 0.5 * stamp.text.chars().count().max(1) as f32;
    let text_height = stamp.font_size;
    let page_map = doc.get_pages();
    let mut pages_to_stamp = Vec::new();
    for page in selected {
        let Some(page_id) = page_map.get(&page).copied() else {
            continue;
        };
        let (page_w, page_h, _) = page_box(doc, page_id);
        let (x, y) = position_xy(
            stamp.position,
            page_w,
            page_h,
            text_width,
            text_height,
            stamp.x,
            stamp.y,
        );
        add_resource(doc, page_id, b"Font", &font_name, font_id)?;
        if let Some(gs_id) = gs_id {
            add_resource(
                doc,
                page_id,
                b"ExtGState",
                gs_name.as_deref().unwrap_or("GS"),
                gs_id,
            )?;
        }
        pages_to_stamp.push((page_id, x, y));
    }
    for (page_id, x, y) in pages_to_stamp {
        let mut operations = vec![Operation::new("q", vec![])];
        if let Some(gs_name) = &gs_name {
            operations.push(Operation::new(
                "gs",
                vec![Object::Name(gs_name.as_bytes().to_vec())],
            ));
        }
        let radians = stamp.rotation.to_radians();
        let cos = radians.cos();
        let sin = radians.sin();
        operations.push(Operation::new(
            "cm",
            vec![
                cos.into(),
                sin.into(),
                (-sin).into(),
                cos.into(),
                x.into(),
                y.into(),
            ],
        ));
        operations.extend([
            Operation::new("BT", vec![]),
            Operation::new(
                "Tf",
                vec![
                    Object::Name(font_name.as_bytes().to_vec()),
                    stamp.font_size.into(),
                ],
            ),
            Operation::new(
                "rg",
                vec![
                    stamp.color[0].into(),
                    stamp.color[1].into(),
                    stamp.color[2].into(),
                ],
            ),
            Operation::new("Tj", vec![Object::string_literal(stamp.text.clone())]),
            Operation::new("ET", vec![]),
            Operation::new("Q", vec![]),
        ]);
        doc.add_to_page_content(page_id, Content { operations })
            .map_err(|e| Error::Internal(format!("cannot draw stamped text: {e}")))?;
    }
    Ok(())
}

fn decode_rgb_image(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), Error> {
    let image = image::load_from_memory(bytes).map_err(|e| {
        Error::BadRequest(format!("Invalid form data: image cannot be decoded ({e})"))
    })?;
    let rgb = image.to_rgb8();
    let (width, height) = rgb.dimensions();
    Ok((width, height, rgb.into_raw()))
}

pub(super) fn stamp_image_document(
    doc: &mut Document,
    stamp: &StampImage,
    image_bytes: &[u8],
) -> Result<(), Error> {
    validate_opacity(stamp.opacity)?;
    let (pixel_w, pixel_h, rgb) = decode_rgb_image(image_bytes)?;
    let (draw_w, draw_h) = match (stamp.width, stamp.height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, w * pixel_h as f32 / pixel_w as f32),
        (None, Some(h)) => (h, h * pixel_w as f32 / pixel_h as f32),
        (None, None) => (pixel_w as f32, pixel_h as f32),
    };
    if draw_w <= 0.0 || draw_h <= 0.0 {
        return Err(Error::BadRequest(
            "Invalid form data: stamp image width and height must be greater than 0".into(),
        ));
    }
    let mut stream_dict = Dictionary::new();
    stream_dict.set("Type", Object::Name(b"XObject".to_vec()));
    stream_dict.set("Subtype", Object::Name(b"Image".to_vec()));
    stream_dict.set("Width", Object::Integer(i64::from(pixel_w)));
    stream_dict.set("Height", Object::Integer(i64::from(pixel_h)));
    stream_dict.set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
    stream_dict.set("BitsPerComponent", Object::Integer(8));
    let mut stream = Stream::new(stream_dict, rgb);
    let _ = stream.compress();
    let image_id = doc
        .try_add_object(Object::Stream(stream))
        .map_err(|e| Error::Internal(format!("cannot add the stamp image: {e}")))?;
    let image_name = format!("GTImg{}", image_id.0);
    let gs_id = if stamp.opacity > 0.0 && stamp.opacity < 1.0 {
        Some(add_opacity_state(doc, stamp.opacity)?)
    } else {
        None
    };
    let gs_name = gs_id.map(|id| format!("GTGS{}", id.0));
    let selected = target_pages(doc, stamp.pages.as_deref())?;
    let page_map = doc.get_pages();
    let mut placements = Vec::new();
    for page in selected {
        let Some(page_id) = page_map.get(&page).copied() else {
            continue;
        };
        let (page_w, page_h, _) = page_box(doc, page_id);
        let (x, y) = position_xy(
            stamp.position,
            page_w,
            page_h,
            draw_w,
            draw_h,
            stamp.x,
            stamp.y,
        );
        doc.add_xobject(page_id, image_name.as_bytes(), image_id)
            .map_err(|e| Error::Internal(format!("cannot attach the stamp image: {e}")))?;
        if let Some(gs_id) = gs_id {
            add_resource(
                doc,
                page_id,
                b"ExtGState",
                gs_name.as_deref().unwrap_or("GS"),
                gs_id,
            )?;
        }
        placements.push((page_id, x, y));
    }
    for (page_id, x, y) in placements {
        let mut operations = vec![Operation::new("q", vec![])];
        if let Some(gs_name) = &gs_name {
            operations.push(Operation::new(
                "gs",
                vec![Object::Name(gs_name.as_bytes().to_vec())],
            ));
        }
        let radians = stamp.rotation.to_radians();
        let cos = radians.cos();
        let sin = radians.sin();
        operations.extend([
            Operation::new(
                "cm",
                vec![
                    cos.into(),
                    sin.into(),
                    (-sin).into(),
                    cos.into(),
                    x.into(),
                    y.into(),
                ],
            ),
            Operation::new(
                "cm",
                vec![
                    draw_w.into(),
                    0.into(),
                    0.into(),
                    draw_h.into(),
                    0.into(),
                    0.into(),
                ],
            ),
            Operation::new("Do", vec![Object::Name(image_name.as_bytes().to_vec())]),
            Operation::new("Q", vec![]),
        ]);
        doc.add_to_page_content(page_id, Content { operations })
            .map_err(|e| Error::Internal(format!("cannot draw the stamped image: {e}")))?;
    }
    Ok(())
}

pub(super) fn stamp_pdf_document(
    doc: &mut Document,
    stamp: &StampPdf,
    source_bytes: &[u8],
) -> Result<(), Error> {
    validate_opacity(stamp.opacity)?;
    if stamp.scale <= 0.0 {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'scale' must be greater than 0".into(),
        ));
    }
    let mut source = Document::load_mem(source_bytes).map_err(|e| {
        Error::BadRequest(format!(
            "Invalid form data: stamp source is not a PDF ({e})"
        ))
    })?;
    let source_count = source.get_pages().len() as u32;
    if stamp.source_page == 0 || stamp.source_page > source_count {
        return Err(Error::BadRequest(format!(
            "Invalid form data: form field 'sourcePage' is invalid (got {}, want a page from 1 to {source_count})",
            stamp.source_page
        )));
    }
    super::materialize_page_attributes(&mut source)?;
    let start = doc.max_id + 1;
    source.renumber_objects_with(start);
    doc.max_id = doc.max_id.max(source.max_id);
    let source_page_id = *source
        .get_pages()
        .get(&stamp.source_page)
        .ok_or_else(|| Error::BadRequest("Invalid PDF stamp source page".into()))?;
    let source_page = source
        .get_dictionary(source_page_id)
        .map_err(|e| Error::BadRequest(format!("Invalid PDF stamp source page: {e}")))?
        .clone();
    let content = source.get_page_content(source_page_id);
    let resources = source_page
        .get(b"Resources")
        .cloned()
        .unwrap_or(Object::Dictionary(Dictionary::new()));
    let media_box = source_page.get(b"MediaBox").cloned().unwrap_or_else(|_| {
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(595),
            Object::Integer(842),
        ])
    });
    let (source_w, source_h) = match source_page
        .get(b"MediaBox")
        .ok()
        .and_then(|v| v.as_array().ok())
    {
        Some(array) if array.len() == 4 => {
            let num = |object: &Object| match object {
                Object::Integer(value) => *value as f32,
                Object::Real(value) => *value,
                _ => 0.0,
            };
            (
                (num(&array[2]) - num(&array[0])).abs(),
                (num(&array[3]) - num(&array[1])).abs(),
            )
        }
        _ => (595.0, 842.0),
    };
    for (id, object) in source.objects {
        doc.objects.insert(id, object);
    }
    let mut form_dict = Dictionary::new();
    form_dict.set("Type", Object::Name(b"XObject".to_vec()));
    form_dict.set("Subtype", Object::Name(b"Form".to_vec()));
    form_dict.set("FormType", Object::Integer(1));
    form_dict.set("BBox", media_box);
    form_dict.set("Resources", resources);
    let form_id = doc
        .try_add_object(Object::Stream(Stream::new(form_dict, content)))
        .map_err(|e| Error::Internal(format!("cannot add the stamp PDF form: {e}")))?;
    let form_name = format!("GTPdf{}", form_id.0);
    let draw_w = source_w * stamp.scale;
    let draw_h = source_h * stamp.scale;
    let gs_id = if stamp.opacity > 0.0 && stamp.opacity < 1.0 {
        Some(add_opacity_state(doc, stamp.opacity)?)
    } else {
        None
    };
    let gs_name = gs_id.map(|id| format!("GTGS{}", id.0));
    let selected = target_pages(doc, stamp.pages.as_deref())?;
    let page_map = doc.get_pages();
    let mut placements = Vec::new();
    for page in selected {
        let Some(page_id) = page_map.get(&page).copied() else {
            continue;
        };
        let (page_w, page_h, _) = page_box(doc, page_id);
        let (x, y) = position_xy(
            stamp.position,
            page_w,
            page_h,
            draw_w,
            draw_h,
            stamp.x,
            stamp.y,
        );
        doc.add_xobject(page_id, form_name.as_bytes(), form_id)
            .map_err(|e| Error::Internal(format!("cannot attach the stamp PDF: {e}")))?;
        if let Some(gs_id) = gs_id {
            add_resource(
                doc,
                page_id,
                b"ExtGState",
                gs_name.as_deref().unwrap_or("GS"),
                gs_id,
            )?;
        }
        placements.push((page_id, x, y));
    }
    for (page_id, x, y) in placements {
        let mut operations = vec![Operation::new("q", vec![])];
        if let Some(gs_name) = &gs_name {
            operations.push(Operation::new(
                "gs",
                vec![Object::Name(gs_name.as_bytes().to_vec())],
            ));
        }
        let radians = stamp.rotation.to_radians();
        let cos = radians.cos();
        let sin = radians.sin();
        operations.extend([
            Operation::new(
                "cm",
                vec![
                    cos.into(),
                    sin.into(),
                    (-sin).into(),
                    cos.into(),
                    x.into(),
                    y.into(),
                ],
            ),
            Operation::new(
                "cm",
                vec![
                    draw_w.into(),
                    0.into(),
                    0.into(),
                    draw_h.into(),
                    0.into(),
                    0.0.into(),
                ],
            ),
            Operation::new("Do", vec![Object::Name(form_name.as_bytes().to_vec())]),
            Operation::new("Q", vec![]),
        ]);
        doc.add_to_page_content(page_id, Content { operations })
            .map_err(|e| Error::Internal(format!("cannot draw the stamped PDF: {e}")))?;
    }
    Ok(())
}

fn find_upload<'a>(
    req: &'a OwnedRequest,
    name: &str,
    field: &str,
) -> Result<&'a super::OwnedUpload, Error> {
    req.uploads
        .iter()
        .find(|upload| upload.filename == name)
        .ok_or_else(|| {
            Error::BadRequest(format!(
                "Invalid form data: form field '{field}' names '{name}', which was not uploaded"
            ))
        })
}

pub(super) fn stamp_text_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(
        req,
        &[
            "text", "pages", "x", "y", "position", "fontSize", "font", "color", "opacity",
            "rotation",
        ],
    )?;
    ensure_pdf_uploads(req)?;
    let stamp = StampText::new(
        field_str(req, "text")
            .ok_or_else(|| {
                Error::BadRequest("Invalid form data: form field 'text' is required".into())
            })?
            .to_string(),
        field_str(req, "pages").map(str::to_string),
        field_f64(req, "x")?,
        field_f64(req, "y")?,
        field_str(req, "position"),
        field_f64(req, "fontSize")?,
        field_str(req, "font"),
        field_str(req, "color"),
        field_f64(req, "opacity")?,
        field_f64(req, "rotation")?,
    )?;
    stamp.validate()?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        let mut doc = load_document(upload, false, false)?;
        stamp_text_document(&mut doc, &stamp)?;
        let path = req
            .temp
            .join(format!("pdf-stamp-text-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    Ok(outputs)
}

pub(super) fn stamp_image_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(
        req,
        &[
            "image", "pages", "x", "y", "position", "width", "height", "opacity", "rotation",
        ],
    )?;
    let image_name = field_str(req, "image").ok_or_else(|| {
        Error::BadRequest("Invalid form data: form field 'image' is required".into())
    })?;
    let image_upload = find_upload(req, image_name, "image")?;
    let bytes = std::fs::read(&image_upload.path)
        .map_err(|e| Error::Internal(format!("cannot read the stamp image: {e}")))?;
    let stamp = StampImage::new(
        image_name.to_string(),
        field_str(req, "pages").map(str::to_string),
        field_f64(req, "x")?,
        field_f64(req, "y")?,
        field_str(req, "position"),
        field_f64(req, "width")?,
        field_f64(req, "height")?,
        field_f64(req, "opacity")?,
        field_f64(req, "rotation")?,
    )?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        if upload.filename == image_name {
            continue;
        }
        let mut doc = load_document(upload, false, false)?;
        stamp_image_document(&mut doc, &stamp, &bytes)?;
        let path = req
            .temp
            .join(format!("pdf-stamp-image-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    ensure_pdf_uploads(req)?;
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}

pub(super) fn stamp_pdf_route(req: &OwnedRequest) -> Result<Vec<Output>, Error> {
    reject_options(
        req,
        &[
            "source",
            "sourcePage",
            "pages",
            "x",
            "y",
            "position",
            "scale",
            "opacity",
            "rotation",
        ],
    )?;
    let source_name = field_str(req, "source").ok_or_else(|| {
        Error::BadRequest("Invalid form data: form field 'source' is required".into())
    })?;
    let source_upload = find_upload(req, source_name, "source")?;
    let bytes = std::fs::read(&source_upload.path)
        .map_err(|e| Error::Internal(format!("cannot read the stamp source: {e}")))?;
    let source_page = field_i64(req, "sourcePage")?.unwrap_or(1);
    if source_page < 0 {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'sourcePage' must be a page number".into(),
        ));
    }
    let source_page = if source_page == 0 {
        1
    } else {
        source_page as u32
    };
    let stamp = StampPdf::new(
        source_name.to_string(),
        source_page,
        field_str(req, "pages").map(str::to_string),
        field_f64(req, "x")?,
        field_f64(req, "y")?,
        field_str(req, "position"),
        field_f64(req, "scale")?,
        field_f64(req, "opacity")?,
        field_f64(req, "rotation")?,
    )?;
    let mut outputs = Vec::new();
    for upload in &req.uploads {
        if upload.filename == source_name {
            continue;
        }
        let mut doc = load_document(upload, false, false)?;
        stamp_pdf_document(&mut doc, &stamp, &bytes)?;
        let path = req
            .temp
            .join(format!("pdf-stamp-pdf-{}.pdf", outputs.len()));
        save_document(&mut doc, &path)?;
        outputs.push(Output::new(output_name(&upload.filename), path));
    }
    ensure_pdf_uploads(req)?;
    if outputs.is_empty() {
        return Err(Error::BadRequest(
            "Invalid form data: form field 'files' is required".into(),
        ));
    }
    Ok(outputs)
}
