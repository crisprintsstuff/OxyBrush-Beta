// Rendering stays on the client. Rust supplies the sculpted positions,
// normals, camera matrices, and visible triangles.
const vertex = `#version 300 es
in vec3 position;
in vec3 normal;
in vec3 paint;
in float mask;
uniform mat4 project;
out vec3 p;
out vec3 n;
out vec3 color;
out float protection;
void main() {
    p = position;
    n = normal;
    color = paint;
    protection = mask;
    gl_Position = project * vec4(position, 1.0);
}`;

const fragment = `#version 300 es
precision highp float;
in vec3 p;
in vec3 n;
in vec3 color;
in float protection;
uniform vec3 eye;
uniform bool selected;
out vec4 pixel;
void main() {
    vec3 N = normalize(n) * (gl_FrontFacing ? 1.0 : -1.0);
    vec3 V = normalize(eye - p);
    vec3 L = normalize(V + vec3(-0.72, 0.94, 0.18));
    float diffuse = max(dot(N, L), 0.0);
    float sheen = pow(max(dot(N, normalize(L + V)), 0.0), 25.0);
    float lens = pow(1.0 - max(dot(V, N), 0.0), 2.0);
    vec3 clay = selected ? vec3(0.78, 0.46, 0.35) : vec3(0.59, 0.57, 0.56);
    vec3 base = all(greaterThanEqual(color, vec3(0.999))) ? clay : color;
    vec3 lit = base * (0.35 + 0.66 * diffuse) + 0.15 * sheen + 0.085 * lens;
    pixel = vec4(mix(lit, lit * vec3(0.37, 0.43, 0.50), clamp(protection, 0.0, 1.0)), 1.0);
}`;

function compile(gl, type, code) {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, code);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
        const log = gl.getShaderInfoLog(shader);
        gl.deleteShader(shader);
        throw new Error(log || 'Could not compile the viewport shader.');
    }
    return shader;
}

function link(gl) {
    const vs = compile(gl, gl.VERTEX_SHADER, vertex);
    const fs = compile(gl, gl.FRAGMENT_SHADER, fragment);
    const program = gl.createProgram();
    gl.attachShader(program, vs);
    gl.attachShader(program, fs);
    gl.linkProgram(program);
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
        throw new Error(gl.getProgramInfoLog(program) || 'Could not create the viewport renderer.');
    }
    return program;
}

export class Viewport {
    constructor(canvas) {
        this.canvas = canvas;
        this.gl = canvas.getContext('webgl2', { alpha: true, antialias: true });
        if (!this.gl) throw new Error('WebGL 2 is unavailable. Enable graphics acceleration or try another browser.');
        const gl = this.gl;
        this.program = link(gl);
        this.project = gl.getUniformLocation(this.program, 'project');
        this.eye = gl.getUniformLocation(this.program, 'eye');
        this.selected = gl.getUniformLocation(this.program, 'selected');
        this.attributes = ['position', 'normal', 'paint', 'mask'].map(name => gl.getAttribLocation(this.program, name));
        this.geometry = new Map();
        gl.enable(gl.DEPTH_TEST);
        gl.clearColor(0, 0, 0, 0);
    }

    replace(sculpt) {
        const gl = this.gl;
        for (const object of this.geometry.values()) {
            gl.deleteVertexArray(object.vao);
            gl.deleteBuffer(object.vertices);
            gl.deleteBuffer(object.indices);
        }
        this.geometry.clear();
        for (let i = 0; i < sculpt.piece_count(); i++) {
            if (!sculpt.visible(i)) continue;
            const triangles = sculpt.indices(i);
            if (!triangles.length) continue;
            const object = {
                vao: gl.createVertexArray(),
                vertices: gl.createBuffer(),
                indices: gl.createBuffer(),
                count: triangles.length,
            };
            gl.bindVertexArray(object.vao);
            gl.bindBuffer(gl.ARRAY_BUFFER, object.vertices);
            gl.bufferData(gl.ARRAY_BUFFER, sculpt.vertices(i), gl.DYNAMIC_DRAW);
            for (const [offset, location] of this.attributes.entries()) {
                gl.enableVertexAttribArray(location);
                gl.vertexAttribPointer(location, offset === 3 ? 1 : 3, gl.FLOAT, false, 40, offset * 12);
            }
            gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, object.indices);
            gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, triangles, gl.STATIC_DRAW);
            this.geometry.set(i, object);
        }
        gl.bindVertexArray(null);
    }

    update(sculpt, index) {
        const object = this.geometry.get(index);
        if (!object) return;
        const gl = this.gl;
        gl.bindBuffer(gl.ARRAY_BUFFER, object.vertices);
        gl.bufferSubData(gl.ARRAY_BUFFER, 0, sculpt.vertices(index));
    }

    draw(sculpt) {
        const gl = this.gl;
        const scale = Math.min(devicePixelRatio || 1, 2);
        const width = Math.max(1, Math.round(this.canvas.clientWidth * scale));
        const height = Math.max(1, Math.round(this.canvas.clientHeight * scale));
        if (width !== this.canvas.width || height !== this.canvas.height) {
            this.canvas.width = width;
            this.canvas.height = height;
        }
        gl.viewport(0, 0, width, height);
        gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        gl.useProgram(this.program);
        gl.uniformMatrix4fv(this.project, false, sculpt.view_projection(width / height));
        gl.uniform3fv(this.eye, sculpt.camera_position());
        for (const [index, object] of this.geometry) {
            gl.uniform1i(this.selected, index === sculpt.selected());
            gl.bindVertexArray(object.vao);
            gl.drawElements(gl.TRIANGLES, object.count, gl.UNSIGNED_INT, 0);
        }
        gl.bindVertexArray(null);
    }
}
