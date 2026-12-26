//! Turns the pictures of videos into what the window can draw. They arrive as `ffmpeg` decodes them, with brightness and colour apart.
//! The graphics processor puts them together, which saves the processor of a Raspberry Pi most of the work.
use glow::HasContext;
use slint::{BorrowedOpenGLTextureBuilder, Image, Rgb8Pixel, SharedPixelBuffer};
use std::collections::HashMap;

/// How a video writes colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colours {
    /// The shares of red and blue in the brightness.
    red: f32,
    blue: f32,
    /// Whether all numbers are used, as cameras often do, or only 16 to 235.
    full: bool,
}

impl Colours {
    /// From what `ffmpeg` says in brackets behind the format, such as "tv, bt709, progressive". Few videos say it all.
    pub fn new(notes: &str, height: usize) -> Self {
        let mut colours = if height >= 720 { Self::HD } else { Self::SD };
        for note in notes.split(',') {
            match note.trim().split('/').next().unwrap_or_default() {
                "pc" => colours.full = true,
                "bt709" => (colours.red, colours.blue) = (Self::HD.red, Self::HD.blue),
                "smpte170m" | "bt470bg" => (colours.red, colours.blue) = (Self::SD.red, Self::SD.blue),
                "bt2020nc" | "bt2020c" => (colours.red, colours.blue) = (0.2627, 0.0593),
                _ => {}
            }
        }
        colours
    }

    const HD: Self = Self { red: 0.2126, blue: 0.0722, full: false };
    const SD: Self = Self { red: 0.299, blue: 0.114, full: false };

    /// What to take away from the three numbers, and by what to multiply them then, column by column. Black is 0 and white 1.
    fn recipe(self) -> ([f32; 3], [f32; 9]) {
        let green = 1. - self.red - self.blue;
        let (black, light, colour) = if self.full { (0., 1., 1.) } else { (16. / 255., 255. / 219., 255. / 224.) };
        let (from_red, from_blue) = (2. * (1. - self.red) * colour, 2. * (1. - self.blue) * colour);
        (
            [black, 128. / 255., 128. / 255.],
            [light, light, light, 0., -from_blue * self.blue / green, from_blue, from_red, -from_red * self.red / green, 0.],
        )
    }
}

/// One picture: the brightness of every pixel, and then two numbers for the colour of every four. Both sides are even.
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub colours: Colours,
    pub bytes: Vec<u8>,
}

impl Frame {
    pub fn length(width: usize, height: usize) -> usize {
        width * height * 3 / 2
    }

    /// The three parts with their sizes.
    fn planes(&self) -> [(usize, usize, &[u8]); 3] {
        let (light, colours) = self.bytes.split_at(self.width * self.height);
        let (first, second) = colours.split_at(colours.len() / 2);
        [(self.width, self.height, light), (self.width / 2, self.height / 2, first), (self.width / 2, self.height / 2, second)]
    }

    /// For windows that are not drawn with OpenGL.
    pub fn to_image(&self) -> Image {
        let [(_, _, light), (_, _, first), (_, _, second)] = self.planes();
        let (offset, factors) = self.colours.recipe();
        let mut picture = SharedPixelBuffer::<Rgb8Pixel>::new(self.width as u32, self.height as u32);
        for (index, pixel) in picture.make_mut_slice().iter_mut().enumerate() {
            let (x, y) = (index % self.width, index / self.width);
            let colour = y / 2 * (self.width / 2) + x / 2;
            let parts = [light[index], first[colour], second[colour]].map(|part| f32::from(part) / 255.);
            let mix = |row: usize| ((0..3).map(|part| (parts[part] - offset[part]) * factors[part * 3 + row]).sum::<f32>() * 255.).round() as u8;
            *pixel = Rgb8Pixel::new(mix(0), mix(1), mix(2));
        }
        Image::from_rgb8(picture)
    }
}

const VERTEX: &str = "#version 100
attribute vec2 corner;
varying vec2 place;
void main() {
    place = corner * 0.5 + 0.5;
    gl_Position = vec4(corner, 0.0, 1.0);
}";
const FRAGMENT: &str = "#version 100
precision highp float;
uniform sampler2D light;
uniform sampler2D first;
uniform sampler2D second;
uniform vec3 offset;
uniform mat3 factors;
varying vec2 place;
void main() {
    vec3 parts = vec3(texture2D(light, place).r, texture2D(first, place).r, texture2D(second, place).r);
    gl_FragColor = vec4(clamp(factors * (parts - offset), 0.0, 1.0), 1.0);
}";

/// Works in the OpenGL context of the window, so everything but `next` may only be called while the window draws.
pub struct Painter {
    gl: glow::Context,
    program: glow::Program,
    corners: glow::Buffer,
    /// OpenGL ES 2, as on a Raspberry Pi 3, has no vertex arrays, and other names for textures with one number.
    array: Option<glow::VertexArray>,
    single: (i32, u32),
    canvases: HashMap<usize, Canvas>,
}

/// The textures of one video.
struct Canvas {
    planes: [glow::Texture; 3],
    /// Two, by turns. The window keeps what it has drawn, and only looks again when the picture is another one.
    targets: [(glow::Texture, glow::Framebuffer); 2],
    size: (i32, i32),
    front: usize,
}

impl Canvas {
    fn image(&self) -> Image {
        // SAFETY: the texture belongs to the context of the window, and lives until the video has gone.
        unsafe { BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(self.targets[self.front].0.0, (self.size.0 as u32, self.size.1 as u32).into()) }.build()
    }
}

impl Painter {
    pub fn new(gl: glow::Context) -> Result<Self, String> {
        // SAFETY: the window has made its context current.
        unsafe {
            let old = gl.version().is_embedded && gl.version().major < 3;
            let program = gl.create_program()?;
            for (kind, source) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(gl.get_shader_info_log(shader));
                }
                gl.attach_shader(program, shader);
                // It goes with the program.
                gl.delete_shader(shader);
            }
            gl.bind_attrib_location(program, 0, "corner");
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            let corners = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(corners));
            let bytes: Vec<u8> = [-1_f32, -1., 1., -1., -1., 1., 1., 1.].iter().flat_map(|corner| corner.to_ne_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            let array = if old { None } else { Some(gl.create_vertex_array()?) };
            let single = if old { (glow::LUMINANCE as i32, glow::LUMINANCE) } else { (glow::R8 as i32, glow::RED) };
            Ok(Self { gl, program, corners, array, single, canvases: HashMap::new() })
        }
    }

    /// The image that the next `paint` of this video fills. `None` before its first one.
    pub fn next(&mut self, video: usize) -> Option<Image> {
        let canvas = self.canvases.get_mut(&video)?;
        canvas.front = 1 - canvas.front;
        Some(canvas.image())
    }

    /// Returns the image, which is another one than `next` said if the size has changed. `place` is how many pixels the video fills.
    pub fn paint(&mut self, video: usize, frame: &Frame, place: (f32, f32)) -> Result<Image, String> {
        // Reading one point for many leaves out lines. Half the size is an exact mean of four pixels.
        let halves = if frame.width as f32 >= place.0 * 2. && frame.height as f32 >= place.1 * 2. { 2 } else { 1 };
        let size = ((frame.width / halves) as i32, (frame.height / halves) as i32);
        if self.canvases.get(&video).is_none_or(|canvas| canvas.size != size) {
            self.remove(video);
            // SAFETY: as in `new`.
            let canvas = unsafe { self.canvas(size)? };
            self.canvases.insert(video, canvas);
        }
        let (gl, canvas) = (&self.gl, &self.canvases[&video]);
        let (offset, factors) = frame.colours.recipe();
        // SAFETY: as in `new`. The planes have as many bytes as their sizes say. The window sets up nearly everything itself when it
        // draws, but not where to.
        unsafe {
            let target = gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING);
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            for test in [glow::BLEND, glow::CULL_FACE, glow::DEPTH_TEST, glow::SCISSOR_TEST, glow::STENCIL_TEST] {
                gl.disable(test);
            }
            gl.color_mask(true, true, true, true);
            gl.use_program(Some(self.program));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            for (index, ((width, height, bytes), name)) in frame.planes().into_iter().zip(["light", "first", "second"]).enumerate() {
                gl.active_texture(glow::TEXTURE0 + index as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(canvas.planes[index]));
                gl.tex_image_2d(glow::TEXTURE_2D, 0, self.single.0, width as i32, height as i32, 0, self.single.1, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(bytes)));
                gl.uniform_1_i32(gl.get_uniform_location(self.program, name).as_ref(), index as i32);
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.uniform_3_f32_slice(gl.get_uniform_location(self.program, "offset").as_ref(), &offset);
            gl.uniform_matrix_3_f32_slice(gl.get_uniform_location(self.program, "factors").as_ref(), false, &factors);
            if self.array.is_some() {
                gl.bind_vertex_array(self.array);
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.corners));
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 0, 0);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(canvas.targets[canvas.front].1));
            gl.viewport(0, 0, size.0, size.1);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);

            gl.bind_framebuffer(glow::FRAMEBUFFER, target);
            gl.viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            if self.array.is_some() {
                gl.bind_vertex_array(None);
            }
            for index in (0..3).rev() {
                gl.active_texture(glow::TEXTURE0 + index);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
        }
        Ok(canvas.image())
    }

    unsafe fn canvas(&self, size: (i32, i32)) -> Result<Canvas, String> {
        let gl = &self.gl;
        let texture = || unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            for (name, value) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
            }
            Ok::<_, String>(texture)
        };
        let target = || unsafe {
            let texture = texture()?;
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, size.0, size.1, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            let before = gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING);
            let buffer = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(buffer));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            gl.bind_framebuffer(glow::FRAMEBUFFER, before);
            if status == glow::FRAMEBUFFER_COMPLETE { Ok((texture, buffer)) } else { Err(format!("OpenGL cannot draw into a texture: {status:#x}")) }
        };
        Ok(Canvas { planes: [texture()?, texture()?, texture()?], targets: [target()?, target()?], size, front: 0 })
    }

    /// Forgets the videos that have gone. No image of theirs may be in use any more.
    pub fn keep(&mut self, stays: impl Fn(usize) -> bool) {
        let gone: Vec<usize> = self.canvases.keys().copied().filter(|video| !stays(*video)).collect();
        gone.into_iter().for_each(|video| self.remove(video));
    }

    fn remove(&mut self, video: usize) {
        if let Some(canvas) = self.canvases.remove(&video) {
            // SAFETY: as in `new`.
            unsafe {
                canvas.planes.into_iter().for_each(|texture| self.gl.delete_texture(texture));
                for (texture, buffer) in canvas.targets {
                    self.gl.delete_framebuffer(buffer);
                    self.gl.delete_texture(texture);
                }
            }
        }
    }

    /// The window gives up its context.
    pub fn end(mut self) {
        self.keep(|_| false);
        // SAFETY: as in `new`.
        unsafe {
            self.gl.delete_program(self.program);
            self.gl.delete_buffer(self.corners);
            if let Some(array) = self.array {
                self.gl.delete_vertex_array(array);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_come_out_right() {
        // Red as `ffmpeg` writes it: with few numbers for HD, and with all of them for a camera.
        for (notes, height, parts) in [("tv, bt709, progressive", 2, [63, 102, 240]), ("progressive", 2, [81, 90, 240]), ("pc, smpte170m/bt709/bt709", 2, [76, 85, 255])] {
            let bytes = [vec![parts[0]; 4], vec![parts[1], parts[2]]].concat();
            assert_eq!(bytes.len(), Frame::length(2, 2));
            let picture = Frame { width: 2, height: 2, colours: Colours::new(notes, height), bytes }.to_image().to_rgb8().unwrap();
            for pixel in picture.as_slice() {
                assert!(pixel.r >= 252 && pixel.g <= 3 && pixel.b <= 3, "{notes}: {pixel:?}");
            }
        }
        assert_eq!((Colours::new("progressive", 1080), Colours::new("progressive", 480)), (Colours::HD, Colours::SD));
    }
}
