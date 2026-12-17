#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

// Keep this object alive until startup submission ends. A nil result leaves
// ordinary launches bounded. An explicit preparation can still run uncached.
@interface UnityPortPreparationStore : NSObject
+ (nullable instancetype)openForBundle:(NSBundle *)bundle total:(int)total force:(BOOL)force;
- (void)finish:(BOOL)success;
- (instancetype)init NS_UNAVAILABLE;
+ (instancetype)new NS_UNAVAILABLE;
@end

NS_ASSUME_NONNULL_END
