#extension GL_KHR_shader_subgroup_arithmetic : require
#extension GL_KHR_shader_subgroup_shuffle : require
layout(set=0,binding=0,std430) readonly buffer Model {uint weights[];};
layout(set=0,binding=1,std430) buffer Scratch {float temp[];};
layout(set=0,binding=2,std430) buffer KV {uint history[];};
layout(set=0,binding=3,std430) buffer IO {uint host[];};
layout(push_constant) uniform Constants{uint p[16];};
const uint stride=17408u;
const uint hidden=0u, normed=2048u, query=4096u, key=6144u, value=6656u, context=7168u, residual=9216u, gate=4096u, up=10240u;
const float eps=1e-5;
const uint layer_size=1982720u;
uint u16w(uint i){return (weights[i>>1]>>((i&1u)*16u))&65535u;}
uint u8w(uint i){return (weights[i>>2]>>((i&3u)*8u))&255u;}
uint u8h(uint i){return (host[i>>2]>>((i&3u)*8u))&255u;}
float f32w(uint i){return uintBitsToFloat(weights[i]);}

// Apply the gate at its sole consumer. A separate activation pass
// would write the same 6,144 floats to scratch only to read them back.
float activation(uint at){
    float x=temp[at];
    if(p[0]==gate)x=x/(1.+exp(-x))*temp[at+up-gate];
    return x;
}
