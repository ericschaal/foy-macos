// Match the optional entry definition emitted by the MetalPort packer.
#import <Foundation/Foundation.h>

static NSString *graphicsEntry(NSString *source) {
    NSString *prefix = @"#define xlatMtlMain ";
    if (![source hasPrefix:prefix]) return @"xlatMtlMain";
    NSRange newline = [source rangeOfString:@"\n"];
    if (newline.location != prefix.length + 11) return nil;
    NSString *name = [source substringWithRange:NSMakeRange(prefix.length, 11)];
    if (![name hasPrefix:@"v"] && ![name hasPrefix:@"f"]) return nil;
    NSCharacterSet *hex = [NSCharacterSet characterSetWithCharactersInString:@"0123456789abcdef"];
    if ([[name substringFromIndex:1] rangeOfCharacterFromSet:hex.invertedSet].location != NSNotFound) return nil;
    return name;
}
