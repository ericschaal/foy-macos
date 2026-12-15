#import "ReadSettings.h"

extern NSString *const FOYPlayerID;
NSDictionary *FOYDefaults(void);

// Each operation returns nil on success or a message suitable for the panel.
@interface FOYSettings : NSObject
@property (nonatomic, readonly) NSURL *player;
@property (nonatomic, readonly) NSDictionary *values;
@property (nonatomic, readonly) BOOL supportsSharedTAA;
@property (nonatomic, readonly) BOOL supportsPrewarm;
@property (nonatomic, readonly) BOOL supportsHangReports;
- (instancetype)initWithDirectory:(NSURL *)directory;
- (NSString *)load;
- (NSString *)save:(NSDictionary *)values;
@end
