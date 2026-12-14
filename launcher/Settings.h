#import <Foundation/Foundation.h>

extern NSString *const FOYPlayerID;
NSDictionary *FOYDefaults(void);
BOOL FOYValidSettings(NSDictionary *settings);

// Each operation returns nil on success or a message suitable for the panel.
@interface FOYSettings : NSObject
@property (nonatomic, readonly) NSURL *player;
@property (nonatomic, readonly) NSDictionary *values;
@property (nonatomic, readonly) BOOL supportsPrewarm;
- (instancetype)initWithDirectory:(NSURL *)directory;
- (NSString *)load;
- (NSString *)save:(NSDictionary *)values;
@end
