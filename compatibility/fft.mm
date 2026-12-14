// Verify both Crest FFT passes using single-frequency synthetic spectra.
// Compare every XYZ sample with the closed-form real Fourier transform.
#import <Metal/Metal.h>
#import <Foundation/Foundation.h>
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdio>
#include <vector>

namespace {
using Complex = std::array<float, 2>;
using Pixel = std::array<_Float16, 4>;
constexpr double tau = 6.283185307179586;
constexpr unsigned cascades = 16;
// Distinct amplitudes detect swapped, repeated and missing texture-array layers.
constexpr float gain(unsigned layer) { return float(cascades-layer)/cascades; }
struct Frequency {unsigned x, y; float re, im;};
constexpr Frequency modes[]={{1,2,0.5f,0.25f}, {3,1,1.f,-0.5f}, {2,3,-0.25f,0.125f}};

static id<MTLTexture> tex(id<MTLDevice> gpu, MTLPixelFormat format, unsigned n, unsigned height, bool array) {
    auto desc=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format width:n height:height mipmapped:NO];
    if (array) {
        desc.textureType=MTLTextureType2DArray;
        desc.arrayLength=cascades;
    }
    desc.usage=array ? MTLTextureUsageShaderRead|MTLTextureUsageShaderWrite : MTLTextureUsageShaderRead;
    desc.storageMode=MTLStorageModeShared;
    return [gpu newTextureWithDescriptor:desc];
}

static id<MTLComputePipelineState> load(id<MTLDevice> gpu, NSString *folder, NSUInteger i, unsigned n) {
    NSError *error=nil;
    NSString *name=[NSString stringWithFormat:@"%lu.metal",(unsigned long)i];
    NSString *source=[NSString stringWithContentsOfFile:[folder stringByAppendingPathComponent:name]
                                           encoding:NSUTF8StringEncoding error:&error];
    MTLCompileOptions *opts=[MTLCompileOptions new];
    opts.languageVersion=MTLLanguageVersion2_3;
    auto lib=source ? [gpu newLibraryWithSource:source options:opts error:&error] : nil;
    auto fn=[lib newFunctionWithName:@"computeMain"];
    auto pso=fn ? [gpu newComputePipelineStateWithFunction:fn error:&error] : nil;
    if (!pso || pso.maxTotalThreadsPerThreadgroup<n) {
        NSLog(@"%@ %@",name,error);
        return nil;
    }
    return pso;
}

static bool test(id<MTLDevice> gpu, id<MTLCommandQueue> queue, NSString *folder, NSArray *rows,
                 unsigned exponent, NSMutableArray *results) {
    const unsigned n=1u<<exponent;
    auto lookup=^(unsigned x,unsigned y) {
        return [rows indexOfObjectPassingTest:^BOOL(NSDictionary *r, NSUInteger i, BOOL *stop) {
            return [r[@"asset"] isEqual:@"FFTCompute"] && [r[@"kernel"] isEqual:@"ComputeFFT"]
                && [r[@"thread_group"] isEqual:@[@(x),@(y),@1]];
        }];
    };
    auto ix=lookup(n,1), iy=lookup(1,n);
    if (ix==NSNotFound || iy==NSNotFound) return false;
    auto horizontal=load(gpu,folder,ix,n);
    auto vertical=load(gpu,folder,iy,n);
    if (!horizontal || !vertical) return false;
    auto butterfly=tex(gpu,MTLPixelFormatRGBA32Float,n,exponent,false);
    auto pixels=tex(gpu,MTLPixelFormatRGBA16Float,n,n,true);
    if (!butterfly || !pixels) return false;
    std::vector<std::array<float,4>> factors(n*exponent);
    for (unsigned j=0; j<exponent; ++j) {
        unsigned span=2u<<j;
        for (unsigned i=0; i<n; ++i) {
            double a=tau*(i%span)/span;
            factors[n*j+i]={float(cos(a)),float(-sin(a)),0,1};
        }
    }
    [butterfly replaceRegion:MTLRegionMake2D(0,0,n,exponent) mipmapLevel:0
                  withBytes:factors.data() bytesPerRow:n*sizeof(factors[0])];
    MTLRegion region=MTLRegionMake2D(0,0,n,n);
    id<MTLTexture> source[3],temp[3];
    for (int channel=0; channel<3; ++channel) {
        source[channel]=tex(gpu,MTLPixelFormatRG32Float,n,n,true);
        temp[channel]=tex(gpu,MTLPixelFormatRG32Float,n,n,true);
        if (!source[channel] || !temp[channel]) return false;
        const auto &m=modes[channel];
        std::vector<Complex> data(n*n);
        for (unsigned l=0; l<cascades; ++l) {
            data[m.y*n+m.x]={gain(l)*m.re,gain(l)*m.im};
            [source[channel] replaceRegion:region mipmapLevel:0 slice:l withBytes:data.data()
                        bytesPerRow:n*sizeof(Complex) bytesPerImage:n*n*sizeof(Complex)];
        }
    }

    auto command=[queue commandBuffer];
    auto enc=[command computeCommandEncoder];
    if (!enc) return false;
    [enc setComputePipelineState:horizontal];
    for (unsigned i=0;i<3;++i) {
        [enc setTexture:temp[i] atIndex:i];
        [enc setTexture:source[i] atIndex:i+3];
    }
    [enc setTexture:butterfly atIndex:6];
    [enc dispatchThreadgroups:MTLSizeMake(1,n,cascades) threadsPerThreadgroup:MTLSizeMake(n,1,1)];
    [enc endEncoding];
    enc=[command computeCommandEncoder];
    if (!enc) return false;
    [enc setComputePipelineState:vertical];
    [enc setTexture:pixels atIndex:0];
    for (unsigned i=0;i<3;++i) [enc setTexture:temp[i] atIndex:i+1];
    [enc setTexture:butterfly atIndex:4];
    [enc dispatchThreadgroups:MTLSizeMake(n,1,cascades) threadsPerThreadgroup:MTLSizeMake(1,n,1)];
    [enc endEncoding];
    [command commit];
    [command waitUntilCompleted];
    if (command.status!=MTLCommandBufferStatusCompleted) {
        NSLog(@"FFT command failed %@",command.error);
        return false;
    }
    std::vector<Pixel> output(n*n);
    double worst=0;
    for (unsigned l=0; l<cascades; ++l) {
        [pixels getBytes:output.data() bytesPerRow:n*sizeof(Pixel) bytesPerImage:n*n*sizeof(Pixel)
                  fromRegion:region mipmapLevel:0 slice:l];
        for (unsigned y=0;y<n;++y) for (unsigned x=0;x<n;++x) for (int c=0;c<3;++c) {
            auto &m=modes[c];
            double phase=tau*(x*m.x+y*m.y)/n;
            double expected=gain(l)*((x+y)%2 ? -1 : 1)*(m.re*cos(phase)-m.im*sin(phase));
            float actual=output[y*n+x][c==0 ? 1 : c==1 ? 0 : 2];
            if (!std::isfinite(actual) || fabs(actual-expected)>0.001) {
                fprintf(stderr,"%u FFT mismatch at %u,%u layer %u channel %d: expected %g observed %g\n",
                        n,x,y,l,c,expected,actual);
                return false;
            }
            worst=std::max(worst,fabs(actual-expected));
        }
    }
    [results addObject:@{@"size":@(n),@"cascades":@(cascades),@"vectors":@(n*n*cascades),@"maxAbsError":@(worst),
        @"staticThreadgroupBytes":@(std::max(horizontal.staticThreadgroupMemoryLength,
                                            vertical.staticThreadgroupMemoryLength))}];
    return true;
}
} // namespace

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc!=2) { fprintf(stderr,"Usage: fft <MetalPort directory>\n"); return 2; }
        id<MTLDevice> gpu=MTLCreateSystemDefaultDevice();
        auto queue=[gpu newCommandQueue];
        if (!queue) { fprintf(stderr,"No Metal device available\n"); return 2; }
        NSString *dir=[NSString stringWithUTF8String:argv[1]];
        NSData *data=[NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:@"programs.json"]];
        NSArray *rows=data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
        if (![rows isKindOfClass:NSArray.class]) return 2;
        NSMutableArray *results=[NSMutableArray array];
        for (unsigned size=3;size<=9;++size) @autoreleasepool {
            if (!test(gpu,queue,dir,rows,size,results)) return 1;
        }
        NSDictionary *report=@{@"device":gpu.name,@"msl":@"2.3",@"tolerance":@0.001,@"passed":results};
        NSData *json=[NSJSONSerialization dataWithJSONObject:report
                      options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:nil];
        [[NSFileHandle fileHandleWithStandardOutput] writeData:json];
        return json ? 0 : 2;
    }
}
