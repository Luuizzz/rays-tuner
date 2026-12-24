use std::sync::{Arc, Mutex};

use eframe::egui::{Color32, PaintCallback, Rect};
use eframe::egui_glow::{CallbackFn, ShaderVersion};
use eframe::glow::{self, HasContext};

const VERTEX: &str = r"
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}";

const FRAGMENT: &str = r"
precision highp float;
uniform vec2 u_size;
uniform float u_time;
uniform vec3 u_accent;
uniform vec3 u_second;
uniform float u_glow;
uniform float u_light;
out vec4 color;

float blob(vec2 p, vec2 center, float radius) {
    float d = length(p - center) / radius;
    return exp(-d * d * 2.2);
}

float grain(vec2 p) {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

void main() {
    float aspect = u_size.x / u_size.y;
    vec2 p = gl_FragCoord.xy / u_size * vec2(aspect, 1.0);
    float t = u_time * 0.22;
    p += 0.07 * vec2(sin(p.y * 2.7 + t * 1.3), cos(p.x * 2.1 - t));

    vec3 warm = u_accent * u_glow;
    vec3 cool = u_second * u_glow;
    vec3 c = vec3(0.057, 0.057, 0.069) * u_light;
    c += warm * 0.30 * blob(p, vec2(aspect * (0.62 + 0.10 * sin(t * 0.9)), 0.98 + 0.07 * cos(t)), 0.85);
    c += cool * 0.22 * blob(p, vec2(aspect * (0.12 + 0.05 * cos(t * 0.7)), 0.16 + 0.10 * sin(t * 1.1)), 0.80);
    c += warm * 0.12 * blob(p, vec2(aspect * (0.98 + 0.04 * sin(t * 1.2)), 0.10 + 0.08 * cos(t * 0.8)), 0.70);
    c += (grain(gl_FragCoord.xy) - 0.5) / 255.0;
    color = vec4(c, 1.0);
}";

struct Program {
    program: glow::Program,
    vao: glow::VertexArray,
}

/// Aspecto del fondo en un fotograma.
#[derive(Clone, Copy)]
pub struct Look {
    pub time: f32,
    pub colors: [Color32; 2],
    pub glow: f32,
    pub light: f32,
}

/// Fondo de luces difusas dibujado en la GPU. Si el shader no compila, queda el color liso.
pub struct Backdrop {
    program: Option<Arc<Mutex<Program>>>,
}

impl Backdrop {
    pub fn new(gl: Option<&Arc<glow::Context>>) -> Self {
        let program = gl.and_then(|gl| match compile(gl) {
            Ok(p) => Some(Arc::new(Mutex::new(p))),
            Err(e) => {
                eprintln!("Fondo animado desactivado: {e}");
                None
            }
        });
        Self { program }
    }

    pub fn paint(&self, rect: Rect, look: Look) -> Option<PaintCallback> {
        let program = self.program.clone()?;
        let [accent, second] = look.colors.map(|c| [c.r(), c.g(), c.b()].map(|v| f32::from(v) / 255.0));
        let draw = move |info: eframe::egui::PaintCallbackInfo, painter: &eframe::egui_glow::Painter| {
            let Ok(p) = program.lock() else { return };
            let gl = painter.gl();
            let size = info.screen_size_px.map(|v| v as f32);
            unsafe {
                gl.disable(glow::BLEND);
                gl.use_program(Some(p.program));
                let at = |name| gl.get_uniform_location(p.program, name);
                gl.uniform_2_f32(at("u_size").as_ref(), size[0], size[1]);
                gl.uniform_1_f32(at("u_time").as_ref(), look.time);
                gl.uniform_3_f32(at("u_accent").as_ref(), accent[0], accent[1], accent[2]);
                gl.uniform_3_f32(at("u_second").as_ref(), second[0], second[1], second[2]);
                gl.uniform_1_f32(at("u_glow").as_ref(), look.glow);
                gl.uniform_1_f32(at("u_light").as_ref(), look.light);
                gl.bind_vertex_array(Some(p.vao));
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.enable(glow::BLEND);
            }
        };
        Some(PaintCallback { rect, callback: Arc::new(CallbackFn::new(draw)) })
    }

    pub fn destroy(&self, gl: &glow::Context) {
        if let Some(p) = self.program.as_ref().and_then(|p| p.lock().ok()) {
            unsafe {
                gl.delete_program(p.program);
                gl.delete_vertex_array(p.vao);
            }
        }
    }
}

fn compile(gl: &glow::Context) -> Result<Program, String> {
    let version = ShaderVersion::get(gl);
    if !version.is_new_shader_interface() {
        return Err("OpenGL demasiado antiguo".into());
    }
    let header = version.version_declaration();
    unsafe {
        let program = gl.create_program()?;
        let mut shaders = Vec::new();
        for (kind, source) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, &format!("{header}\n{source}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                return Err(gl.get_shader_info_log(shader));
            }
            gl.attach_shader(program, shader);
            shaders.push(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        for shader in shaders {
            gl.detach_shader(program, shader);
            gl.delete_shader(shader);
        }
        Ok(Program { program, vao: gl.create_vertex_array()? })
    }
}
