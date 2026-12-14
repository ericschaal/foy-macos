#import <Foundation/Foundation.h>

extern NSString *const FOYPlayerID;
NSDictionary *FOYDefaults(void);
BOOL FOYValidResolution(NSString *size);
BOOL FOYValidSettings(NSDictionary *settings);
NSArray<NSString *> *FOYArguments(NSDictionary *settings);

// Each operation returns nil on success or a message suitable for the panel.
@interface FOYSettings : NSObject
@property (nonatomic, readonly) NSURL *player;
@property (nonatomic, readonly) NSDictionary *values;
- (instancetype)initWithDirectory:(NSURL *)directory;
- (NSString *)load;
- (NSString *)save:(NSDictionary *)values;
@end
