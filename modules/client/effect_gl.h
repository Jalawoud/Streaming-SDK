// SDL GL path for a validated effect plan. The presenter uploads the three
// original video planes once in place of SDL_UpdateTexture + SDL_RenderCopy.
// It makes no copy of the render target and has no worker dependency here.
int streaming_gl_prepare_effect(void *stage) {
    Stage *s = stage;
    if (!s || SDL_RenderFlush(s->renderer) || SDL_GL_GetCurrentContext() != s->context) return 0;
    if (s->effect_program) return 1;

    GLuint program = glCreateProgram();
    if (!program) return 0;
#ifdef STREAMING_GL21
    shader(program, GL_VERTEX_SHADER, STREAMING_GL_SHADER
        "varying vec2 uv; void main(){vec2 p=gl_Vertex.xy;"
        "gl_Position=vec4(2.*p-1.,0.,1.); uv=vec2(p.x,1.-p.y); }");
#else
    shader(program, GL_VERTEX_SHADER, STREAMING_GL_SHADER
        "out vec2 uv; void main(){ vec2 p=vec2((gl_VertexID<<1)&2, gl_VertexID&2);"
        "gl_Position=vec4(2.*p-1.,0.,1.); uv=vec2(p.x,1.-p.y); }");
#endif
    shader(program, GL_FRAGMENT_SHADER, STREAMING_GL_SHADER
#ifdef STREAMING_GL21
        "varying vec2 uv;\n#define color gl_FragColor\n#define readPlane(tex,at) texture2D(tex,at).r\n"
#else
        "in vec2 uv; out vec4 color;\n#define readPlane(tex,at) textureLod(tex,at,0.).r\n"
#endif
        "uniform sampler2D yPlane,uPlane,vPlane; uniform vec2 sourceSize;"
        "uniform vec2 targetSize; uniform vec3 settings; uniform int fullRange;"
        "vec3 effectSource(vec2 at){ vec3 raw=vec3(readPlane(yPlane,at),"
        "readPlane(uPlane,at),readPlane(vPlane,at));"
        "vec3 c=fullRange!=0 ? raw-vec3(0.,128./255.,128./255.) :"
        "(raw*255.-vec3(16.,128.,128.))/vec3(219.,224.,224.);"
        "return clamp(c.x+vec3(1.5748*c.z,-.187324*c.y-.468124*c.z,1.8556*c.y),0.,1.);}"
#define STREAMING_EFFECT_BLOCK(x) #x "\n"
#include "effect.glsl"
        "void main(){ vec3 rgb=effectPicture(uv,sourceSize,targetSize,"
        "settings.x,settings.y); vec2 p=vec2(gl_FragCoord.x,targetSize.y-gl_FragCoord.y);"
        "color=vec4(effectDither(rgb,p,settings.z,255.),1.); }");
    glLinkProgram(program);
    GLint ok = 0;
    glGetProgramiv(program, GL_LINK_STATUS, &ok);
    if (!ok) {
        char reason[512] = {0};
        glGetProgramInfoLog(program, sizeof(reason), NULL, reason);
        fprintf(stderr, "[draw] effect program link failed: %s\n", reason);
        glDeleteProgram(program);
        return 0;
    }
    s->effect_source = glGetUniformLocation(program, "sourceSize");
    s->effect_size = glGetUniformLocation(program, "targetSize");
    s->effect_settings = glGetUniformLocation(program, "settings");
    s->effect_range = glGetUniformLocation(program, "fullRange");
    GLint current;
    glGetIntegerv(GL_CURRENT_PROGRAM, &current);
    glUseProgram(program);
    glUniform1i(glGetUniformLocation(program, "yPlane"), 0);
    glUniform1i(glGetUniformLocation(program, "uPlane"), 1);
    glUniform1i(glGetUniformLocation(program, "vPlane"), 2);
    glUseProgram(current);
    glGenTextures(3, s->planes);
    if (!s->planes[0] || !s->planes[1] || !s->planes[2] ||
        s->effect_source < 0 || s->effect_size < 0 || s->effect_settings < 0 || s->effect_range < 0) {
        glDeleteProgram(program);
        return 0;
    }
    s->effect_program = program;
    const char *renderer = (const char *)glGetString(GL_RENDERER);
    fprintf(stderr, "[draw] trusted GL effect presenter: %s%s\n", renderer ? renderer : "unknown",
        renderer && (strstr(renderer, "llvmpipe") || strstr(renderer, "softpipe") ||
                     strstr(renderer, "Software Rasterizer") || strstr(renderer, "SwiftShader"))
            ? " (software)" : "");
    return 1;
}

int streaming_gl_effect(void *stage, const StreamingEffectPlanV1 *plan,
                        const uint8_t *bytes, size_t length, unsigned w, unsigned h, int full) {
    Stage *s = stage;
    int width, height;
    if (!s || !s->effect_program || !plan || plan->size != sizeof(*plan) ||
        plan->scale > STREAMING_SCALE_SHARP_BILINEAR || plan->deband > 16 || plan->dither > 2 ||
        !bytes || !w || !h || w > 8192 || h > 8192 ||
        length != w*h + 2*((w+1)/2)*((h+1)/2) ||
        SDL_RenderFlush(s->renderer) || SDL_GL_GetCurrentContext() != s->context ||
        SDL_GetRendererOutputSize(s->renderer, &width, &height) || width <= 0 || height <= 0) return 0;
    State saved;
    save(&saved);
    bind_target(s, saved.draw);
    glViewport(0, 0, width, height);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
#ifdef STREAMING_GL21
    const GLenum storage = GL_LUMINANCE8, format = GL_LUMINANCE;
#else
    const GLenum storage = GL_R8, format = GL_RED;
#endif
    const int resize = s->plane_width != w || s->plane_height != h;
    for (int i = 0; i < 3; ++i) {
        unsigned x = i ? (w+1)/2 : w, y = i ? (h+1)/2 : h;
        glActiveTexture(GL_TEXTURE0 + i);
        glBindTexture(GL_TEXTURE_2D, s->planes[i]);
        if (resize) {
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            glTexImage2D(GL_TEXTURE_2D, 0, storage, x, y, 0, format, GL_UNSIGNED_BYTE, NULL);
        }
        glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, x, y, format, GL_UNSIGNED_BYTE, bytes);
        bytes += x*y;
    }
#ifndef STREAMING_GL21
    glBindVertexArray(s->vao);
#endif
    glUseProgram(s->effect_program);
    glUniform2f(s->effect_source, (float)w, (float)h);
    glUniform2f(s->effect_size, (float)width, (float)height);
    glUniform3f(s->effect_settings, (float)plan->scale, (float)plan->deband, (float)plan->dither);
    glUniform1i(s->effect_range, full);
    triangle();
    int ok = glGetError() == GL_NO_ERROR;
    restore(&saved);
    if (ok) {
        s->plane_width = w;
        s->plane_height = h;
    }
    return ok;
}
