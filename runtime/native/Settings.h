#import "ReadSettings.h"

extern NSString *const UnityPortPlayerID;
NSDictionary *UnityPortDefaults(void);

// Each operation returns nil on success or a message suitable for the panel.
@interface UnityPortSettings : NSObject
@property (nonatomic, readonly) NSURL *player;
@property (nonatomic, readonly) NSDictionary *values;
- (instancetype)initWithDirectory:(NSURL *)directory;
- (NSString *)load;
- (NSString *)save:(NSDictionary *)values;
@end
