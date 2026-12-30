// What the daemon and the extension call at each other's end of their connection. Both are compiled by clang: the
// system takes no protocol for this that was made at run time.
//
// Nothing is answered here: an answer is a message of its own, with the number of its question (`src/message.rs`).

#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

/// The name of the service at the extension's end.
static NSString *const AsyaDriveServiceName = @"io.github.dogusp.AsyaDrive.link";

/// Posted by the extension when it was started and nobody is connected. It says nothing else, and whoever posts it
/// has the daemon look, no more.
static NSString *const AsyaDriveWaitingName = @"io.github.dogusp.AsyaDrive.file-provider.waiting";

/// The extension's end.
@protocol AsyaDriveExtensionEnd <NSObject>
/// The first call: which layout the messages have.
- (void)beginWithProtocol:(NSInteger)version;
/// An answer, or a word in between.
- (void)take:(NSData *)message file:(nullable NSFileHandle *)file;
@end

/// The daemon's end.
@protocol AsyaDriveDaemonEnd <NSObject>
/// A question.
- (void)take:(NSData *)message file:(nullable NSFileHandle *)file;
@end

NS_ASSUME_NONNULL_END
