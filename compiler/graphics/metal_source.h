// Both validation passes compile the exact, content-addressed Metal program.
#import <CommonCrypto/CommonDigest.h>
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import "metal_entry.h"

static NSString *sourceDigest(NSData *data) {
    if (!data || data.length > UINT32_MAX) return nil;
    unsigned char hash[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(data.bytes, (CC_LONG)data.length, hash);
    static const char digits[] = "0123456789abcdef";
    char hex[2 * CC_SHA256_DIGEST_LENGTH + 1];
    for (unsigned i = 0; i < CC_SHA256_DIGEST_LENGTH; ++i) {
        hex[2*i] = digits[hash[i] >> 4];
        hex[2*i+1] = digits[hash[i] & 15];
    }
    hex[sizeof(hex)-1] = '\0';
    return [NSString stringWithUTF8String:hex];
}

static NSString *compileProgram(id<MTLDevice> device, MTLCompileOptions *options,
                                NSString *directory, NSString *key, MTLFunctionType stage,
                                NSString *prepass, id<MTLFunction> *result) {
    if (![key isKindOfClass:NSString.class] || key.length != CC_SHA256_DIGEST_LENGTH * 2 ||
        [key rangeOfCharacterFromSet:[NSCharacterSet characterSetWithCharactersInString:
            @"0123456789abcdef"].invertedSet].location != NSNotFound) return @"Invalid key";
    NSString *file = [key stringByAppendingPathExtension:@"metal"];
    NSData *data = [NSData dataWithContentsOfFile:[directory stringByAppendingPathComponent:file]];
    if (!data.length) return @"Missing source";
    if (![sourceDigest(data) isEqualToString:key]) return @"Source digest mismatch";
    NSString *source = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    if (!source) return @"Invalid source encoding";
    NSString *entry = stage == MTLFunctionTypeKernel ? @"computeMain" : graphicsEntry(source);
    if (!entry) return @"Malformed entry point";
    NSError *error = nil;
    id<MTLLibrary> library = [device newLibraryWithSource:source options:options error:&error];
    if (!library) return error.localizedDescription ?: @"Metal compile failed";
    id<MTLFunction> function = [library newFunctionWithName:entry];
    if (!function) return @"Entry point missing";
    if (function.functionType != stage) return @"Unexpected shader stage";
    if (prepass) {
        if (stage != MTLFunctionTypeVertex || [prepass isEqual:entry]) return @"Invalid prepass";
        function = [library newFunctionWithName:prepass];
        if (!function || function.functionType != stage) return @"Vertex prepass missing";
    }
    *result = function;
    return nil;
}

static inline NSDictionary *shaderTargets(NSString *directory) {
    NSString *path = [directory stringByAppendingPathComponent:@"sources.json"];
    NSData *bytes = [NSData dataWithContentsOfFile:path];
    id manifest = bytes ? [NSJSONSerialization JSONObjectWithData:bytes options:0 error:NULL] : nil;
    return [manifest isKindOfClass:NSDictionary.class] ? manifest : nil;
}

// The standalone checker, pipeline linker and device probes use the same target.
static NSString *compileTarget(id<MTLDevice> device, MTLCompileOptions *options,
                               NSString *directory, NSString *key, id stage,
                               BOOL checkPrepass, id<MTLFunction> *result) {
    NSString *prepass = nil;
    if ([stage isKindOfClass:NSDictionary.class]) {
        if ([stage count] != 1) return @"Unknown shader target";
        if ([stage[@"vertex_prepass"] isKindOfClass:NSString.class]) {
            if (checkPrepass) prepass = stage[@"vertex_prepass"];
            stage = @"vertex";
        } else if ([stage[@"rasterization_disabled"] isEqual:@"vertex"]) {
            if (!checkPrepass) return @"Non-rasterizing vertex stage cannot be paired";
            stage = @"vertex";
        } else if (![stage[@"metal_3_1"] isEqual:@"compute"] && ![stage[@"metal_3_1"] isEqual:@"fragment"]) {
            return @"Unknown shader target";
        } else if (@available(macOS 14.0, *)) {
            options = [options copy];
            options.languageVersion = MTLLanguageVersion3_1;
            stage = stage[@"metal_3_1"];
        } else {
            return @"Texture atomics require Metal 3.1";
        }
    }
    MTLFunctionType type;
    if ([stage isEqual:@"vertex"]) type = MTLFunctionTypeVertex;
    else if ([stage isEqual:@"fragment"]) type = MTLFunctionTypeFragment;
    else if ([stage isEqual:@"compute"]) type = MTLFunctionTypeKernel;
    else return @"Unknown shader stage";

    return compileProgram(device, options, directory, key, type, prepass, result);
}
