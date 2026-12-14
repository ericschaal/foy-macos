// Standalone QueryDisplacements readback test for the two local shader probes.
// The data uses 12-byte vectors and 32-byte CascadeParams as in Crest.dll.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>

namespace {
constexpr unsigned side = 16, layers = 4, queries = 64;
struct V3 {
    float x, y, z;
    V3 operator*(float f) const { return {x*f, y*f, z*f}; }
    V3 operator+(V3 v) const { return {x+v.x, y+v.y, z+v.z}; }
};
struct Cascade {
    float x, z, scale, textureRes, inverseRes, texelWidth, weight, wavelength;
};
struct Frame {
    V3 center;
    float pad, slices, meshLerp, unused[18];
};
static_assert(sizeof(Frame)==96 && sizeof(V3)==12 && sizeof(Cascade)==32);
using WaterTexel = std::array<_Float16,4>;
using DepthTexel = std::array<float,2>;
enum Pattern { Flat, Uniform, Layers, Sloped };

struct Ocean {
    Frame frame = {{3, 0, -5}, 0, layers, 0.125f, {}};
    Cascade cascade[layers];
    WaterTexel waves[layers][side][side] = {};
    DepthTexel depths[layers][side][side] = {};
    V3 positions[queries];

    explicit Ocean(Pattern pattern) {
        for (unsigned l=0; l<layers; ++l) {
            float step = float(1u << l);
            cascade[l] = {frame.center.x, frame.center.z, 4*step, side, 1.f/side, step, 1, 0};
            for (unsigned y=0; y<side; ++y) for (unsigned x=0; x<side; ++x) {
                if (pattern==Flat) continue;
                float depth = -0.375f;
                V3 d = {0.25f, 1.25f, -0.125f};
                if (pattern==Layers || pattern==Sloped) {
                    d = {0.125f*(1+l), 0.5f*l, -0.0625f*(1+l)};
                    depth = (l+1)*0.03125f;
                }
                if (pattern==Sloped) {
                    d = d + V3{(x-8.f)/128, (x-8.f)/32 + (y-8.f)/64, (y-8.f)/256};
                    depth += (x-8.f)/128 - (y-8.f)/256;
                }
                waves[l][y][x] = {(_Float16)d.x, (_Float16)d.y, (_Float16)d.z, 0};
                depths[l][y][x] = {100, depth};
            }
        }
        // Include sub-texel positions, LOD transitions and positions near array edges.
        constexpr float offsets[8] = {-22.f, -11.75f, -6.25f, -1.375f, 0, 3.5f, 6.125f, 15.f};
        for (unsigned i=0; i<queries; ++i) {
            positions[i]={frame.center.x+offsets[i%8], frame.center.z+offsets[i/8],
                          (i%7==0 ? 2.125f : i%11==0 ? 4.25f : 0.5f)};
        }
    }

    V3 sample(unsigned l, float x, float z) const {
        const auto &c=cascade[l];
        float u=(x-c.x)/c.texelWidth + (side-1)*0.5f;
        float v=(z-c.z)/c.texelWidth + (side-1)*0.5f;
        auto pixel=[&](int i, int j) {
            i=std::clamp(i,0,int(side-1)); j=std::clamp(j,0,int(side-1));
            const auto &w=waves[l][j][i];
            return V3{w[0], float(w[1])+depths[l][j][i][1], w[2]};
        };
        int i=int(floorf(u)), j=int(floorf(v));
        float a=u-i, b=v-j;
        auto line=[&](int k) {return pixel(i,k)*(1-a) + pixel(i+1,k)*a;};
        return line(j)*(1-b) + line(j+1)*b;
    }

    V3 reference(V3 q) const {
        // Invert the horizontal displacement fixed point before returning height.
        float x=q.x, z=q.y;
        float minLOD=floorf(log2f(std::max(q.z/cascade[0].texelWidth,1.f)));
        V3 d={};
        for (int iteration=0; iteration<=4; ++iteration) {
            float dist=std::max(fabsf(x-frame.center.x), fabsf(z-frame.center.z));
            float lod=std::clamp(log2f(std::max(dist/cascade[0].scale,1.f)), minLOD, float(layers-2));
            unsigned l=unsigned(floorf(lod));
            float blend=std::clamp((lod-l-0.15f)/0.70f,0.f,1.f);
            if (l==0) blend=std::min(blend+frame.meshLerp,1.f);
            d=sample(l,x,z)*(1-blend)+sample(l+1,x,z)*blend;
            x=q.x-d.x;
            z=q.y-d.z;
        }
        return d;
    }
};

static id<MTLTexture> upload(id<MTLDevice> device, MTLPixelFormat format, const void *bytes,
                             unsigned pixelSize) {
    MTLTextureDescriptor *d=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
                                    width:side height:side mipmapped:NO];
    d.textureType=MTLTextureType2DArray;
    d.arrayLength=layers;
    d.usage=MTLTextureUsageShaderRead;
    d.storageMode=MTLStorageModeShared;
    id<MTLTexture> tex=[device newTextureWithDescriptor:d];
    NSUInteger stride=side*pixelSize;
    for (unsigned l=0; l<layers; ++l)
        [tex replaceRegion:MTLRegionMake2D(0,0,side,side) mipmapLevel:0 slice:l
                withBytes:static_cast<const uint8_t *>(bytes)+l*side*stride
                bytesPerRow:stride bytesPerImage:side*stride];
    return tex;
}

static bool run(id<MTLDevice> device, id<MTLCommandQueue> queue, id<MTLComputePipelineState> pipeline,
                bool metalport, Pattern pattern, float &worst) {
    Ocean f(pattern);
    auto storage=MTLResourceStorageModeShared;
    id<MTLBuffer> out=[device newBufferWithLength:sizeof(f.positions) options:storage];
    id<MTLTexture> wave=upload(device, MTLPixelFormatRGBA16Float, f.waves, sizeof(WaterTexel));
    id<MTLTexture> depth=upload(device, MTLPixelFormatRG32Float, f.depths, sizeof(DepthTexel));
    id<MTLCommandBuffer> cmd=[queue commandBuffer];
    id<MTLComputeCommandEncoder> enc=[cmd computeCommandEncoder];
    if (!out || !wave || !depth || !enc) return false;
    memset(out.contents, 0xff, sizeof(f.positions)); // NaN sentinel for missing writes
    [enc setComputePipelineState:pipeline];
    [enc setBuffer:out offset:0 atIndex:metalport ? 0 : 3];
    [enc setBytes:&f.frame length:sizeof(f.frame) atIndex:metalport ? 1 : 0];
    [enc setBytes:f.positions length:sizeof(f.positions) atIndex:metalport ? 2 : 1];
    [enc setBytes:f.cascade length:sizeof(f.cascade) atIndex:metalport ? 3 : 2];
    [enc setTexture:wave atIndex:0];
    [enc setTexture:depth atIndex:1];
    if (!metalport) {
        MTLSamplerDescriptor *sd=[MTLSamplerDescriptor new];
        sd.minFilter=sd.magFilter=MTLSamplerMinMagFilterLinear;
        sd.sAddressMode=sd.tAddressMode=MTLSamplerAddressModeClampToEdge;
        [enc setSamplerState:[device newSamplerStateWithDescriptor:sd] atIndex:0];
    }
    [enc dispatchThreadgroups:MTLSizeMake(1,1,1) threadsPerThreadgroup:MTLSizeMake(queries,1,1)];
    [enc endEncoding];
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status!=MTLCommandBufferStatusCompleted) {
        NSLog(@"Crest command failed %@",cmd.error);
        return false;
    }
    auto result=static_cast<const V3 *>(out.contents);
    worst=0;
    for (unsigned i=0; i<queries; ++i) {
        auto a=result[i], e=f.reference(f.positions[i]);
        if (!(std::isfinite(a.x)&&std::isfinite(a.y)&&std::isfinite(a.z))) return false;
        float deviation=std::max({fabsf(a.x-e.x),fabsf(a.y-e.y),fabsf(a.z-e.z)});
        worst=std::max(worst,deviation);
        if (deviation>0.002f) {
            fprintf(stderr,"case %d query %u XYZ expected [%g,%g,%g], observed [%g,%g,%g]\n",
                    pattern,i,e.x,e.y,e.z,a.x,a.y,a.z);
            return false;
        }
    }
    return true;
}
} // namespace

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc!=2 && argc!=3) {
            fprintf(stderr,"Usage: crest <MetalPort directory> [SPIRV-Cross directory]\n");
            return 2;
        }
        id<MTLDevice> device=MTLCreateSystemDefaultDevice();
        id<MTLCommandQueue> queue=[device newCommandQueue];
        if (!queue) { fprintf(stderr,"No Metal device available\n"); return 2; }
        NSMutableArray *results=[NSMutableArray array];
        NSArray *patterns=@[@"flat",@"constant",@"layered",@"sloped"];
        for (int arg=1; arg<argc; ++arg) {
            bool metalport=arg==1;
            NSString *dir=[NSString stringWithUTF8String:argv[arg]];
            NSData *data=[NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:@"programs.json"]];
            NSArray *rows=data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
            if (![rows isKindOfClass:NSArray.class]) return 2;
            NSUInteger index=[rows indexOfObjectPassingTest:^BOOL(NSDictionary *r, NSUInteger i, BOOL *stop) {
                return [r[@"asset"] isEqual:@"QueryDisplacements"] &&
                    [r[@"kernel"] isEqual:@"CSMain"] && [r[@"thread_group"] isEqual:@[@64,@1,@1]];
            }];
            if (index==NSNotFound) return 2;
            NSString *path=[dir stringByAppendingPathComponent:[NSString stringWithFormat:@"%lu.metal",(unsigned long)index]];
            NSError *error=nil;
            NSString *source=[NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:&error];
            MTLCompileOptions *opts=[MTLCompileOptions new];
            opts.languageVersion=MTLLanguageVersion2_3;
            id<MTLLibrary> lib=source ? [device newLibraryWithSource:source options:opts error:&error] : nil;
            id<MTLFunction> fn=[lib newFunctionWithName:(metalport ? @"computeMain" : @"main0")];
            id<MTLComputePipelineState> pso=fn ? [device newComputePipelineStateWithFunction:fn error:&error] : nil;
            if (!pso || pso.maxTotalThreadsPerThreadgroup < queries) {
                NSLog(@"Crest compile failed %@",error);
                return 1;
            }
            for (Pattern pat : {Flat, Uniform, Layers, Sloped}) {
                float worst=0;
                if (!run(device,queue,pso,metalport,pat,worst)) return 1;
                [results addObject:@{@"route":metalport ? @"MetalPort" : @"SPIRV-Cross",
                     @"case":patterns[pat], @"vectors":@(queries), @"maxAbsError":@(worst)}];
            }
        }
        NSDictionary *report=@{@"device":device.name,@"msl":@"2.3",@"tolerance":@0.002,@"passed":results};
        NSData *json=[NSJSONSerialization dataWithJSONObject:report options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:nil];
        [[NSFileHandle fileHandleWithStandardOutput] writeData:json];
        return json ? 0 : 2;
    }
}
