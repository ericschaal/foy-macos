// Exercise the actual GPU Instancer kernels and partial threadgroups with synthetic inputs.
#import <Metal/Metal.h>
#import <Foundation/Foundation.h>
#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <vector>

namespace {
using Pixel = std::array<float,4>;
using Matrix = std::array<float,16>;
constexpr auto storage = MTLResourceStorageModeShared;

struct Test {
    id<MTLDevice> gpu;
    id<MTLCommandQueue> queue;
    NSString *dir;
    NSArray *rows;
    NSMutableArray *results;

    template<class Bind>
    bool run(NSArray *buffers, NSArray *textures, NSArray *samplers, MTLSize extent, Bind bind) {
        // Select the operation by its parameter signature. Read all Metal slots
        // from the extracted descriptor, including the hidden append counter.
        auto matches=[rows indexesOfObjectsPassingTest:^BOOL(NSDictionary *r, NSUInteger, BOOL *) {
            NSDictionary *b=r[@"bindings"];
            return [b[@"cbs"] count]==1 && ![b[@"inBuffers"] count]
                && [[NSSet setWithArray:[b[@"outBuffers"] allKeys]] isEqual:[NSSet setWithArray:buffers]]
                && [[NSSet setWithArray:[b[@"textures"] allKeys]] isEqual:[NSSet setWithArray:textures]]
                && [[NSSet setWithArray:[b[@"samplers"] allKeys]] isEqual:[NSSet setWithArray:samplers]];
        }];
        if (matches.count!=1) return false;
        NSUInteger i=matches.firstIndex;
        NSString *name=rows[i][@"kernel"];
        NSDictionary *bindings=rows[i][@"bindings"];
        NSArray *size=rows[i][@"thread_group"];
        auto threads=MTLSizeMake([size[0] unsignedIntValue],[size[1] unsignedIntValue],[size[2] unsignedIntValue]);
        if (!threads.width || !threads.height || !threads.depth) return false;
        auto ceildiv=[](NSUInteger a, NSUInteger b){return (a+b-1)/b;};
        auto groups=MTLSizeMake(ceildiv(extent.width,threads.width),ceildiv(extent.height,threads.height),
                                ceildiv(extent.depth,threads.depth));
        NSError *error=nil;
        NSString *file=[NSString stringWithFormat:@"%lu.metal",(unsigned long)i];
        NSString *src=[NSString stringWithContentsOfFile:[dir stringByAppendingPathComponent:file]
                                           encoding:NSUTF8StringEncoding error:&error];
        MTLCompileOptions *opts=[MTLCompileOptions new];
        opts.languageVersion=MTLLanguageVersion2_3;
        auto lib=src ? [gpu newLibraryWithSource:src options:opts error:&error] : nil;
        auto fn=[lib newFunctionWithName:@"computeMain"];
        auto pso=fn ? [gpu newComputePipelineStateWithFunction:fn error:&error] : nil;
        auto command=[queue commandBuffer];
        auto enc=[command computeCommandEncoder];
        if (!pso || !enc || threads.width*threads.height*threads.depth>pso.maxTotalThreadsPerThreadgroup) {
            NSLog(@"%@ %@",name,error);
            return false;
        }
        [enc setComputePipelineState:pso];
        if (!bind(enc,bindings,[[bindings[@"cbs"] allValues].firstObject unsignedIntValue])) {
            [enc endEncoding];
            return false;
        }
        [enc dispatchThreadgroups:groups threadsPerThreadgroup:threads];
        [enc endEncoding];
        [command commit];
        [command waitUntilCompleted];
        if (command.status!=MTLCommandBufferStatusCompleted) {
            NSLog(@"%@ %@",name,command.error);
            return false;
        }
        [results addObject:@{@"kernel":name,@"threads":size,
            @"groups":@[@(groups.width),@(groups.height),@(groups.depth)],
            @"extent":@[@(extent.width),@(extent.height),@(extent.depth)]}];
        return true;
    }

    id<MTLTexture> texture(unsigned width, unsigned height, const Pixel *data) {
        auto desc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA32Float
                                 width:width height:height mipmapped:NO];
        desc.storageMode=MTLStorageModeShared;
        desc.usage=MTLTextureUsageShaderRead|MTLTextureUsageShaderWrite;
        auto tex=[gpu newTextureWithDescriptor:desc];
        [tex replaceRegion:MTLRegionMake2D(0,0,width,height) mipmapLevel:0
                 withBytes:data bytesPerRow:width*sizeof(Pixel)];
        return tex;
    }

    bool visibility() {
        constexpr unsigned n=1031, capacity=n+1024, lane=1, shift=2;
        unsigned args[]={n,shift,lane,0};
        std::vector<unsigned> input(capacity*4);
        std::vector<unsigned> expected;
        for (unsigned i=0;i<capacity;++i) {
            input[4*i+lane]=i%3;
            if (i<n && i%3==shift) expected.push_back(i);
        }
        auto src=[gpu newBufferWithBytes:input.data() length:input.size()*4 options:storage];
        auto dst=[gpu newBufferWithLength:capacity*4 options:storage];
        auto counter=[gpu newBufferWithLength:4 options:storage];
        if (!src || !dst || !counter) return false;
        memset(dst.contents,0xff,dst.length);
        memset(counter.contents,0,4);
        bool ok=run(@[@"gpuiInstanceLODData",@"gpuiTransformationMatrix_LOD0"],@[],@[],
                    MTLSizeMake(n,1,1),[&](auto enc, NSDictionary *b, unsigned cb){
            unsigned append=[b[@"outBuffers"][@"gpuiTransformationMatrix_LOD0"] unsignedIntValue];
            if (!(append >> 16)) return false;
            [enc setBuffer:src offset:0 atIndex:[b[@"outBuffers"][@"gpuiInstanceLODData"] unsignedIntValue]];
            [enc setBuffer:dst offset:0 atIndex:append & 0xffff];
            [enc setBytes:args length:sizeof(args) atIndex:cb];
            [enc setBuffer:counter offset:0 atIndex:(append >> 16)-1];
            return true;
        });
        if (!ok || *static_cast<unsigned *>(counter.contents)!=expected.size()) return false;
        auto data=static_cast<unsigned *>(dst.contents);
        std::sort(data,data+expected.size());
        return std::equal(expected.begin(),expected.end(),data)
            && std::all_of(data+expected.size(),data+capacity,[](unsigned v){return v==UINT32_MAX;});
    }

    bool copy() {
        constexpr unsigned w=29, h=17, offset=3, width=w+2*offset;
        unsigned args[]={offset,w,h,0,0,0,0,0};
        std::vector<Pixel> input(w*h), output(width*h), expected(width*h);
        for (unsigned i=0;i<w*h;++i)
            expected[(i/w)*width+i%w+offset]=input[i]={float(i),float(i%w),float(i/w),1};
        auto src=texture(w,h,input.data()), dst=texture(width,h,output.data());
        if (!src || !dst) return false;
        bool ok=run(@[@"destination"],@[@"source"],@[],MTLSizeMake(w,h,1),
                    [&](auto enc, NSDictionary *b, unsigned cb){
            [enc setTexture:dst atIndex:[b[@"outBuffers"][@"destination"] unsignedIntValue]];
            [enc setTexture:src atIndex:[b[@"textures"][@"source"] unsignedIntValue]];
            [enc setBytes:args length:sizeof(args) atIndex:cb];
            return true;
        });
        if (!ok) return false;
        [dst getBytes:output.data() bytesPerRow:width*sizeof(Pixel)
                 fromRegion:MTLRegionMake2D(0,0,width,h) mipmapLevel:0];
        return output==expected;
    }

    bool grass() {
        constexpr unsigned n=21, height=n+1, capacity=32*32;
        struct Parameters {
            unsigned detailResolution=n, heightResolution=height, pad[2]={};
            Pixel origin={0,2,0,0}, terrain={n,4,n,0}, scale={1,1,1,1};
            Pixel maps={n,n,height,height}, noiseAndDensity={1,0.25f,1,0};
        } args;
        static_assert(sizeof(args)==96);
        Pixel white={1,1,1,1};
        auto noise=texture(1,1,&white);
        auto sampler=[gpu newSamplerStateWithDescriptor:[MTLSamplerDescriptor new]];
        auto matrices=[gpu newBufferWithLength:capacity*sizeof(Matrix) options:storage];
        auto counter=[gpu newBufferWithLength:4 options:storage];
        if (!noise || !sampler || !matrices || !counter) return false;
        memset(matrices.contents,0xff,matrices.length);
        memset(counter.contents,0,4);
        std::vector<unsigned> detail(n*n,1);
        std::vector<float> heights(height*height,0.25f);
        bool ok=run(@[@"gpuiInstanceData",@"detailMapData",@"heightMapData",@"counterBuffer"],
                    @[@"healthyDryNoiseTexture"],@[@"healthyDryNoiseTexture"],MTLSizeMake(n,1,n),
                    [&](auto enc, NSDictionary *b, unsigned cb){
            [enc setTexture:noise atIndex:[b[@"textures"][@"healthyDryNoiseTexture"] unsignedIntValue]];
            [enc setSamplerState:sampler atIndex:[b[@"samplers"][@"healthyDryNoiseTexture"] unsignedIntValue]];
            [enc setBuffer:matrices offset:0 atIndex:[b[@"outBuffers"][@"gpuiInstanceData"] unsignedIntValue]];
            [enc setBytes:detail.data() length:detail.size()*4 atIndex:[b[@"outBuffers"][@"detailMapData"] unsignedIntValue]];
            [enc setBytes:heights.data() length:heights.size()*4 atIndex:[b[@"outBuffers"][@"heightMapData"] unsignedIntValue]];
            [enc setBuffer:counter offset:0 atIndex:[b[@"outBuffers"][@"counterBuffer"] unsignedIntValue]];
            [enc setBytes:&args length:sizeof(args) atIndex:cb];
            return true;
        });
        if (!ok || *static_cast<unsigned *>(counter.contents)!=n*n) return false;
        auto data=static_cast<const Matrix *>(matrices.contents);
        std::array<bool,n*n> seen{};
        for (unsigned i=0;i<n*n;++i) {
            auto &m=data[i];
            if (!std::all_of(m.begin(),m.end(),[](float v){return std::isfinite(v);})
                    || m[12]<0 || m[12]>=n || m[13]!=3 || m[14]<0 || m[14]>=n || m[15]!=1)
                return false;
            unsigned cell=unsigned(m[14])*n+unsigned(m[12]);
            if (seen[cell]) return false;
            seen[cell]=true;
        }
        auto end=reinterpret_cast<const unsigned char *>(data+capacity);
        return std::all_of(reinterpret_cast<const unsigned char *>(data+n*n),end,
                           [](unsigned char v){return v==0xff;});
    }
};
} // namespace

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc!=2) return 2;
        NSString *dir=[NSString stringWithUTF8String:argv[1]];
        NSData *data=[NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:@"programs.json"]];
        NSArray *rows=data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
        auto gpu=MTLCreateSystemDefaultDevice();
        if (!gpu || ![rows isKindOfClass:NSArray.class]) return 2;
        Test test{gpu,[gpu newCommandQueue],dir,rows,[NSMutableArray array]};
        if (!test.visibility()) { NSLog(@"GPU Instancer visibility failed"); return 1; }
        if (!test.copy()) { NSLog(@"GPU Instancer texture copy failed"); return 1; }
        if (!test.grass()) { NSLog(@"GPU Instancer grass placement failed"); return 1; }
        NSDictionary *report=@{@"device":gpu.name,@"msl":@"2.3",@"passed":test.results};
        NSData *json=[NSJSONSerialization dataWithJSONObject:report
                      options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:nil];
        if (!json) return 2;
        [[NSFileHandle fileHandleWithStandardOutput] writeData:json];
        return 0;
    }
}
