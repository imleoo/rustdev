// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'client.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$HostEvent {





@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
  return 'HostEvent()';
}


}

/// @nodoc
class $HostEventCopyWith<$Res>  {
$HostEventCopyWith(HostEvent _, $Res Function(HostEvent) __);
}


/// Adds pattern-matching-related methods to [HostEvent].
extension HostEventPatterns on HostEvent {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( HostEvent_Sessions value)?  sessions,TResult Function( HostEvent_Externals value)?  externals,TResult Function( HostEvent_Tools value)?  tools,TResult Function( HostEvent_Usage value)?  usage,TResult Function( HostEvent_Attached value)?  attached,TResult Function( HostEvent_Snapshot value)?  snapshot,TResult Function( HostEvent_Output value)?  output,TResult Function( HostEvent_Exited value)?  exited,TResult Function( HostEvent_Detached value)?  detached,TResult Function( HostEvent_Error value)?  error,TResult Function( HostEvent_SwitchFailed value)?  switchFailed,TResult Function( HostEvent_GithubRepos value)?  githubRepos,TResult Function( HostEvent_Cloned value)?  cloned,TResult Function( HostEvent_Browse value)?  browse,TResult Function( HostEvent_ImageUploaded value)?  imageUploaded,TResult Function( HostEvent_Projects value)?  projects,TResult Function( HostEvent_Dir value)?  dir,TResult Function( HostEvent_File value)?  file,TResult Function( HostEvent_Written value)?  written,TResult Function( HostEvent_Bytes value)?  bytes,TResult Function( HostEvent_GitStatus value)?  gitStatus,TResult Function( HostEvent_GitDiff value)?  gitDiff,TResult Function( HostEvent_Closed value)?  closed,TResult Function( HostEvent_SessionWaiting value)?  sessionWaiting,TResult Function( HostEvent_HistoryPage value)?  historyPage,required TResult orElse(),}){
final _that = this;
switch (_that) {
case HostEvent_Sessions() when sessions != null:
return sessions(_that);case HostEvent_Externals() when externals != null:
return externals(_that);case HostEvent_Tools() when tools != null:
return tools(_that);case HostEvent_Usage() when usage != null:
return usage(_that);case HostEvent_Attached() when attached != null:
return attached(_that);case HostEvent_Snapshot() when snapshot != null:
return snapshot(_that);case HostEvent_Output() when output != null:
return output(_that);case HostEvent_Exited() when exited != null:
return exited(_that);case HostEvent_Detached() when detached != null:
return detached(_that);case HostEvent_Error() when error != null:
return error(_that);case HostEvent_SwitchFailed() when switchFailed != null:
return switchFailed(_that);case HostEvent_GithubRepos() when githubRepos != null:
return githubRepos(_that);case HostEvent_Cloned() when cloned != null:
return cloned(_that);case HostEvent_Browse() when browse != null:
return browse(_that);case HostEvent_ImageUploaded() when imageUploaded != null:
return imageUploaded(_that);case HostEvent_Projects() when projects != null:
return projects(_that);case HostEvent_Dir() when dir != null:
return dir(_that);case HostEvent_File() when file != null:
return file(_that);case HostEvent_Written() when written != null:
return written(_that);case HostEvent_Bytes() when bytes != null:
return bytes(_that);case HostEvent_GitStatus() when gitStatus != null:
return gitStatus(_that);case HostEvent_GitDiff() when gitDiff != null:
return gitDiff(_that);case HostEvent_Closed() when closed != null:
return closed(_that);case HostEvent_SessionWaiting() when sessionWaiting != null:
return sessionWaiting(_that);case HostEvent_HistoryPage() when historyPage != null:
return historyPage(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( HostEvent_Sessions value)  sessions,required TResult Function( HostEvent_Externals value)  externals,required TResult Function( HostEvent_Tools value)  tools,required TResult Function( HostEvent_Usage value)  usage,required TResult Function( HostEvent_Attached value)  attached,required TResult Function( HostEvent_Snapshot value)  snapshot,required TResult Function( HostEvent_Output value)  output,required TResult Function( HostEvent_Exited value)  exited,required TResult Function( HostEvent_Detached value)  detached,required TResult Function( HostEvent_Error value)  error,required TResult Function( HostEvent_SwitchFailed value)  switchFailed,required TResult Function( HostEvent_GithubRepos value)  githubRepos,required TResult Function( HostEvent_Cloned value)  cloned,required TResult Function( HostEvent_Browse value)  browse,required TResult Function( HostEvent_ImageUploaded value)  imageUploaded,required TResult Function( HostEvent_Projects value)  projects,required TResult Function( HostEvent_Dir value)  dir,required TResult Function( HostEvent_File value)  file,required TResult Function( HostEvent_Written value)  written,required TResult Function( HostEvent_Bytes value)  bytes,required TResult Function( HostEvent_GitStatus value)  gitStatus,required TResult Function( HostEvent_GitDiff value)  gitDiff,required TResult Function( HostEvent_Closed value)  closed,required TResult Function( HostEvent_SessionWaiting value)  sessionWaiting,required TResult Function( HostEvent_HistoryPage value)  historyPage,}){
final _that = this;
switch (_that) {
case HostEvent_Sessions():
return sessions(_that);case HostEvent_Externals():
return externals(_that);case HostEvent_Tools():
return tools(_that);case HostEvent_Usage():
return usage(_that);case HostEvent_Attached():
return attached(_that);case HostEvent_Snapshot():
return snapshot(_that);case HostEvent_Output():
return output(_that);case HostEvent_Exited():
return exited(_that);case HostEvent_Detached():
return detached(_that);case HostEvent_Error():
return error(_that);case HostEvent_SwitchFailed():
return switchFailed(_that);case HostEvent_GithubRepos():
return githubRepos(_that);case HostEvent_Cloned():
return cloned(_that);case HostEvent_Browse():
return browse(_that);case HostEvent_ImageUploaded():
return imageUploaded(_that);case HostEvent_Projects():
return projects(_that);case HostEvent_Dir():
return dir(_that);case HostEvent_File():
return file(_that);case HostEvent_Written():
return written(_that);case HostEvent_Bytes():
return bytes(_that);case HostEvent_GitStatus():
return gitStatus(_that);case HostEvent_GitDiff():
return gitDiff(_that);case HostEvent_Closed():
return closed(_that);case HostEvent_SessionWaiting():
return sessionWaiting(_that);case HostEvent_HistoryPage():
return historyPage(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( HostEvent_Sessions value)?  sessions,TResult? Function( HostEvent_Externals value)?  externals,TResult? Function( HostEvent_Tools value)?  tools,TResult? Function( HostEvent_Usage value)?  usage,TResult? Function( HostEvent_Attached value)?  attached,TResult? Function( HostEvent_Snapshot value)?  snapshot,TResult? Function( HostEvent_Output value)?  output,TResult? Function( HostEvent_Exited value)?  exited,TResult? Function( HostEvent_Detached value)?  detached,TResult? Function( HostEvent_Error value)?  error,TResult? Function( HostEvent_SwitchFailed value)?  switchFailed,TResult? Function( HostEvent_GithubRepos value)?  githubRepos,TResult? Function( HostEvent_Cloned value)?  cloned,TResult? Function( HostEvent_Browse value)?  browse,TResult? Function( HostEvent_ImageUploaded value)?  imageUploaded,TResult? Function( HostEvent_Projects value)?  projects,TResult? Function( HostEvent_Dir value)?  dir,TResult? Function( HostEvent_File value)?  file,TResult? Function( HostEvent_Written value)?  written,TResult? Function( HostEvent_Bytes value)?  bytes,TResult? Function( HostEvent_GitStatus value)?  gitStatus,TResult? Function( HostEvent_GitDiff value)?  gitDiff,TResult? Function( HostEvent_Closed value)?  closed,TResult? Function( HostEvent_SessionWaiting value)?  sessionWaiting,TResult? Function( HostEvent_HistoryPage value)?  historyPage,}){
final _that = this;
switch (_that) {
case HostEvent_Sessions() when sessions != null:
return sessions(_that);case HostEvent_Externals() when externals != null:
return externals(_that);case HostEvent_Tools() when tools != null:
return tools(_that);case HostEvent_Usage() when usage != null:
return usage(_that);case HostEvent_Attached() when attached != null:
return attached(_that);case HostEvent_Snapshot() when snapshot != null:
return snapshot(_that);case HostEvent_Output() when output != null:
return output(_that);case HostEvent_Exited() when exited != null:
return exited(_that);case HostEvent_Detached() when detached != null:
return detached(_that);case HostEvent_Error() when error != null:
return error(_that);case HostEvent_SwitchFailed() when switchFailed != null:
return switchFailed(_that);case HostEvent_GithubRepos() when githubRepos != null:
return githubRepos(_that);case HostEvent_Cloned() when cloned != null:
return cloned(_that);case HostEvent_Browse() when browse != null:
return browse(_that);case HostEvent_ImageUploaded() when imageUploaded != null:
return imageUploaded(_that);case HostEvent_Projects() when projects != null:
return projects(_that);case HostEvent_Dir() when dir != null:
return dir(_that);case HostEvent_File() when file != null:
return file(_that);case HostEvent_Written() when written != null:
return written(_that);case HostEvent_Bytes() when bytes != null:
return bytes(_that);case HostEvent_GitStatus() when gitStatus != null:
return gitStatus(_that);case HostEvent_GitDiff() when gitDiff != null:
return gitDiff(_that);case HostEvent_Closed() when closed != null:
return closed(_that);case HostEvent_SessionWaiting() when sessionWaiting != null:
return sessionWaiting(_that);case HostEvent_HistoryPage() when historyPage != null:
return historyPage(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( List<SessionInfo> list)?  sessions,TResult Function( List<ExternalInfo> list)?  externals,TResult Function( List<String> names)?  tools,TResult Function( List<ToolUsage> list)?  usage,TResult Function( PlatformInt64 session,  int rows,  int cols)?  attached,TResult Function( Uint8List data)?  snapshot,TResult Function( Uint8List data)?  output,TResult Function( PlatformInt64 session,  int? code)?  exited,TResult Function()?  detached,TResult Function( String message)?  error,TResult Function( String message)?  switchFailed,TResult Function( PlatformInt64 id,  List<GithubRepo> repos,  String? error)?  githubRepos,TResult Function( PlatformInt64 id,  String? path,  String? error)?  cloned,TResult Function( String path,  String? parent,  List<String> dirs,  bool truncated)?  browse,TResult Function( PlatformInt64 id,  String? path,  String? error)?  imageUploaded,TResult Function( List<ProjectInfo> list)?  projects,TResult Function( String project,  String path,  List<DirEntry> entries)?  dir,TResult Function( String project,  String path,  BigInt size,  bool truncated,  bool binary,  Uint8List data,  String rev)?  file,TResult Function( String project,  String path,  BigInt size,  String rev)?  written,TResult Function( String project,  String path,  BigInt offset,  Uint8List data,  BigInt total)?  bytes,TResult Function( String project,  String text)?  gitStatus,TResult Function( String project,  String? path,  String text,  bool truncated)?  gitDiff,TResult Function( String reason)?  closed,TResult Function( PlatformInt64? session,  String tool,  String cwd)?  sessionWaiting,TResult Function( BigInt start,  Uint8List data,  bool hasMore,  Uint8List? snapshot)?  historyPage,required TResult orElse(),}) {final _that = this;
switch (_that) {
case HostEvent_Sessions() when sessions != null:
return sessions(_that.list);case HostEvent_Externals() when externals != null:
return externals(_that.list);case HostEvent_Tools() when tools != null:
return tools(_that.names);case HostEvent_Usage() when usage != null:
return usage(_that.list);case HostEvent_Attached() when attached != null:
return attached(_that.session,_that.rows,_that.cols);case HostEvent_Snapshot() when snapshot != null:
return snapshot(_that.data);case HostEvent_Output() when output != null:
return output(_that.data);case HostEvent_Exited() when exited != null:
return exited(_that.session,_that.code);case HostEvent_Detached() when detached != null:
return detached();case HostEvent_Error() when error != null:
return error(_that.message);case HostEvent_SwitchFailed() when switchFailed != null:
return switchFailed(_that.message);case HostEvent_GithubRepos() when githubRepos != null:
return githubRepos(_that.id,_that.repos,_that.error);case HostEvent_Cloned() when cloned != null:
return cloned(_that.id,_that.path,_that.error);case HostEvent_Browse() when browse != null:
return browse(_that.path,_that.parent,_that.dirs,_that.truncated);case HostEvent_ImageUploaded() when imageUploaded != null:
return imageUploaded(_that.id,_that.path,_that.error);case HostEvent_Projects() when projects != null:
return projects(_that.list);case HostEvent_Dir() when dir != null:
return dir(_that.project,_that.path,_that.entries);case HostEvent_File() when file != null:
return file(_that.project,_that.path,_that.size,_that.truncated,_that.binary,_that.data,_that.rev);case HostEvent_Written() when written != null:
return written(_that.project,_that.path,_that.size,_that.rev);case HostEvent_Bytes() when bytes != null:
return bytes(_that.project,_that.path,_that.offset,_that.data,_that.total);case HostEvent_GitStatus() when gitStatus != null:
return gitStatus(_that.project,_that.text);case HostEvent_GitDiff() when gitDiff != null:
return gitDiff(_that.project,_that.path,_that.text,_that.truncated);case HostEvent_Closed() when closed != null:
return closed(_that.reason);case HostEvent_SessionWaiting() when sessionWaiting != null:
return sessionWaiting(_that.session,_that.tool,_that.cwd);case HostEvent_HistoryPage() when historyPage != null:
return historyPage(_that.start,_that.data,_that.hasMore,_that.snapshot);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( List<SessionInfo> list)  sessions,required TResult Function( List<ExternalInfo> list)  externals,required TResult Function( List<String> names)  tools,required TResult Function( List<ToolUsage> list)  usage,required TResult Function( PlatformInt64 session,  int rows,  int cols)  attached,required TResult Function( Uint8List data)  snapshot,required TResult Function( Uint8List data)  output,required TResult Function( PlatformInt64 session,  int? code)  exited,required TResult Function()  detached,required TResult Function( String message)  error,required TResult Function( String message)  switchFailed,required TResult Function( PlatformInt64 id,  List<GithubRepo> repos,  String? error)  githubRepos,required TResult Function( PlatformInt64 id,  String? path,  String? error)  cloned,required TResult Function( String path,  String? parent,  List<String> dirs,  bool truncated)  browse,required TResult Function( PlatformInt64 id,  String? path,  String? error)  imageUploaded,required TResult Function( List<ProjectInfo> list)  projects,required TResult Function( String project,  String path,  List<DirEntry> entries)  dir,required TResult Function( String project,  String path,  BigInt size,  bool truncated,  bool binary,  Uint8List data,  String rev)  file,required TResult Function( String project,  String path,  BigInt size,  String rev)  written,required TResult Function( String project,  String path,  BigInt offset,  Uint8List data,  BigInt total)  bytes,required TResult Function( String project,  String text)  gitStatus,required TResult Function( String project,  String? path,  String text,  bool truncated)  gitDiff,required TResult Function( String reason)  closed,required TResult Function( PlatformInt64? session,  String tool,  String cwd)  sessionWaiting,required TResult Function( BigInt start,  Uint8List data,  bool hasMore,  Uint8List? snapshot)  historyPage,}) {final _that = this;
switch (_that) {
case HostEvent_Sessions():
return sessions(_that.list);case HostEvent_Externals():
return externals(_that.list);case HostEvent_Tools():
return tools(_that.names);case HostEvent_Usage():
return usage(_that.list);case HostEvent_Attached():
return attached(_that.session,_that.rows,_that.cols);case HostEvent_Snapshot():
return snapshot(_that.data);case HostEvent_Output():
return output(_that.data);case HostEvent_Exited():
return exited(_that.session,_that.code);case HostEvent_Detached():
return detached();case HostEvent_Error():
return error(_that.message);case HostEvent_SwitchFailed():
return switchFailed(_that.message);case HostEvent_GithubRepos():
return githubRepos(_that.id,_that.repos,_that.error);case HostEvent_Cloned():
return cloned(_that.id,_that.path,_that.error);case HostEvent_Browse():
return browse(_that.path,_that.parent,_that.dirs,_that.truncated);case HostEvent_ImageUploaded():
return imageUploaded(_that.id,_that.path,_that.error);case HostEvent_Projects():
return projects(_that.list);case HostEvent_Dir():
return dir(_that.project,_that.path,_that.entries);case HostEvent_File():
return file(_that.project,_that.path,_that.size,_that.truncated,_that.binary,_that.data,_that.rev);case HostEvent_Written():
return written(_that.project,_that.path,_that.size,_that.rev);case HostEvent_Bytes():
return bytes(_that.project,_that.path,_that.offset,_that.data,_that.total);case HostEvent_GitStatus():
return gitStatus(_that.project,_that.text);case HostEvent_GitDiff():
return gitDiff(_that.project,_that.path,_that.text,_that.truncated);case HostEvent_Closed():
return closed(_that.reason);case HostEvent_SessionWaiting():
return sessionWaiting(_that.session,_that.tool,_that.cwd);case HostEvent_HistoryPage():
return historyPage(_that.start,_that.data,_that.hasMore,_that.snapshot);}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( List<SessionInfo> list)?  sessions,TResult? Function( List<ExternalInfo> list)?  externals,TResult? Function( List<String> names)?  tools,TResult? Function( List<ToolUsage> list)?  usage,TResult? Function( PlatformInt64 session,  int rows,  int cols)?  attached,TResult? Function( Uint8List data)?  snapshot,TResult? Function( Uint8List data)?  output,TResult? Function( PlatformInt64 session,  int? code)?  exited,TResult? Function()?  detached,TResult? Function( String message)?  error,TResult? Function( String message)?  switchFailed,TResult? Function( PlatformInt64 id,  List<GithubRepo> repos,  String? error)?  githubRepos,TResult? Function( PlatformInt64 id,  String? path,  String? error)?  cloned,TResult? Function( String path,  String? parent,  List<String> dirs,  bool truncated)?  browse,TResult? Function( PlatformInt64 id,  String? path,  String? error)?  imageUploaded,TResult? Function( List<ProjectInfo> list)?  projects,TResult? Function( String project,  String path,  List<DirEntry> entries)?  dir,TResult? Function( String project,  String path,  BigInt size,  bool truncated,  bool binary,  Uint8List data,  String rev)?  file,TResult? Function( String project,  String path,  BigInt size,  String rev)?  written,TResult? Function( String project,  String path,  BigInt offset,  Uint8List data,  BigInt total)?  bytes,TResult? Function( String project,  String text)?  gitStatus,TResult? Function( String project,  String? path,  String text,  bool truncated)?  gitDiff,TResult? Function( String reason)?  closed,TResult? Function( PlatformInt64? session,  String tool,  String cwd)?  sessionWaiting,TResult? Function( BigInt start,  Uint8List data,  bool hasMore,  Uint8List? snapshot)?  historyPage,}) {final _that = this;
switch (_that) {
case HostEvent_Sessions() when sessions != null:
return sessions(_that.list);case HostEvent_Externals() when externals != null:
return externals(_that.list);case HostEvent_Tools() when tools != null:
return tools(_that.names);case HostEvent_Usage() when usage != null:
return usage(_that.list);case HostEvent_Attached() when attached != null:
return attached(_that.session,_that.rows,_that.cols);case HostEvent_Snapshot() when snapshot != null:
return snapshot(_that.data);case HostEvent_Output() when output != null:
return output(_that.data);case HostEvent_Exited() when exited != null:
return exited(_that.session,_that.code);case HostEvent_Detached() when detached != null:
return detached();case HostEvent_Error() when error != null:
return error(_that.message);case HostEvent_SwitchFailed() when switchFailed != null:
return switchFailed(_that.message);case HostEvent_GithubRepos() when githubRepos != null:
return githubRepos(_that.id,_that.repos,_that.error);case HostEvent_Cloned() when cloned != null:
return cloned(_that.id,_that.path,_that.error);case HostEvent_Browse() when browse != null:
return browse(_that.path,_that.parent,_that.dirs,_that.truncated);case HostEvent_ImageUploaded() when imageUploaded != null:
return imageUploaded(_that.id,_that.path,_that.error);case HostEvent_Projects() when projects != null:
return projects(_that.list);case HostEvent_Dir() when dir != null:
return dir(_that.project,_that.path,_that.entries);case HostEvent_File() when file != null:
return file(_that.project,_that.path,_that.size,_that.truncated,_that.binary,_that.data,_that.rev);case HostEvent_Written() when written != null:
return written(_that.project,_that.path,_that.size,_that.rev);case HostEvent_Bytes() when bytes != null:
return bytes(_that.project,_that.path,_that.offset,_that.data,_that.total);case HostEvent_GitStatus() when gitStatus != null:
return gitStatus(_that.project,_that.text);case HostEvent_GitDiff() when gitDiff != null:
return gitDiff(_that.project,_that.path,_that.text,_that.truncated);case HostEvent_Closed() when closed != null:
return closed(_that.reason);case HostEvent_SessionWaiting() when sessionWaiting != null:
return sessionWaiting(_that.session,_that.tool,_that.cwd);case HostEvent_HistoryPage() when historyPage != null:
return historyPage(_that.start,_that.data,_that.hasMore,_that.snapshot);case _:
  return null;

}
}

}

/// @nodoc


class HostEvent_Sessions extends HostEvent {
  const HostEvent_Sessions({required final  List<SessionInfo> list}): _list = list,super._();
  

 final  List<SessionInfo> _list;
 List<SessionInfo> get list {
  if (_list is EqualUnmodifiableListView) return _list;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_list);
}


/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_SessionsCopyWith<HostEvent_Sessions> get copyWith => _$HostEvent_SessionsCopyWithImpl<HostEvent_Sessions>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Sessions&&const DeepCollectionEquality().equals(other._list, _list));
}


@override
int get hashCode => Object.hash(runtimeType,const DeepCollectionEquality().hash(_list));

@override
String toString() {
  return 'HostEvent.sessions(list: $list)';
}


}

/// @nodoc
abstract mixin class $HostEvent_SessionsCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_SessionsCopyWith(HostEvent_Sessions value, $Res Function(HostEvent_Sessions) _then) = _$HostEvent_SessionsCopyWithImpl;
@useResult
$Res call({
 List<SessionInfo> list
});




}
/// @nodoc
class _$HostEvent_SessionsCopyWithImpl<$Res>
    implements $HostEvent_SessionsCopyWith<$Res> {
  _$HostEvent_SessionsCopyWithImpl(this._self, this._then);

  final HostEvent_Sessions _self;
  final $Res Function(HostEvent_Sessions) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? list = null,}) {
  return _then(HostEvent_Sessions(
list: null == list ? _self._list : list // ignore: cast_nullable_to_non_nullable
as List<SessionInfo>,
  ));
}


}

/// @nodoc


class HostEvent_Externals extends HostEvent {
  const HostEvent_Externals({required final  List<ExternalInfo> list}): _list = list,super._();
  

 final  List<ExternalInfo> _list;
 List<ExternalInfo> get list {
  if (_list is EqualUnmodifiableListView) return _list;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_list);
}


/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_ExternalsCopyWith<HostEvent_Externals> get copyWith => _$HostEvent_ExternalsCopyWithImpl<HostEvent_Externals>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Externals&&const DeepCollectionEquality().equals(other._list, _list));
}


@override
int get hashCode => Object.hash(runtimeType,const DeepCollectionEquality().hash(_list));

@override
String toString() {
  return 'HostEvent.externals(list: $list)';
}


}

/// @nodoc
abstract mixin class $HostEvent_ExternalsCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_ExternalsCopyWith(HostEvent_Externals value, $Res Function(HostEvent_Externals) _then) = _$HostEvent_ExternalsCopyWithImpl;
@useResult
$Res call({
 List<ExternalInfo> list
});




}
/// @nodoc
class _$HostEvent_ExternalsCopyWithImpl<$Res>
    implements $HostEvent_ExternalsCopyWith<$Res> {
  _$HostEvent_ExternalsCopyWithImpl(this._self, this._then);

  final HostEvent_Externals _self;
  final $Res Function(HostEvent_Externals) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? list = null,}) {
  return _then(HostEvent_Externals(
list: null == list ? _self._list : list // ignore: cast_nullable_to_non_nullable
as List<ExternalInfo>,
  ));
}


}

/// @nodoc


class HostEvent_Tools extends HostEvent {
  const HostEvent_Tools({required final  List<String> names}): _names = names,super._();
  

 final  List<String> _names;
 List<String> get names {
  if (_names is EqualUnmodifiableListView) return _names;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_names);
}


/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_ToolsCopyWith<HostEvent_Tools> get copyWith => _$HostEvent_ToolsCopyWithImpl<HostEvent_Tools>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Tools&&const DeepCollectionEquality().equals(other._names, _names));
}


@override
int get hashCode => Object.hash(runtimeType,const DeepCollectionEquality().hash(_names));

@override
String toString() {
  return 'HostEvent.tools(names: $names)';
}


}

/// @nodoc
abstract mixin class $HostEvent_ToolsCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_ToolsCopyWith(HostEvent_Tools value, $Res Function(HostEvent_Tools) _then) = _$HostEvent_ToolsCopyWithImpl;
@useResult
$Res call({
 List<String> names
});




}
/// @nodoc
class _$HostEvent_ToolsCopyWithImpl<$Res>
    implements $HostEvent_ToolsCopyWith<$Res> {
  _$HostEvent_ToolsCopyWithImpl(this._self, this._then);

  final HostEvent_Tools _self;
  final $Res Function(HostEvent_Tools) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? names = null,}) {
  return _then(HostEvent_Tools(
names: null == names ? _self._names : names // ignore: cast_nullable_to_non_nullable
as List<String>,
  ));
}


}

/// @nodoc


class HostEvent_Usage extends HostEvent {
  const HostEvent_Usage({required final  List<ToolUsage> list}): _list = list,super._();
  

 final  List<ToolUsage> _list;
 List<ToolUsage> get list {
  if (_list is EqualUnmodifiableListView) return _list;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_list);
}


/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_UsageCopyWith<HostEvent_Usage> get copyWith => _$HostEvent_UsageCopyWithImpl<HostEvent_Usage>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Usage&&const DeepCollectionEquality().equals(other._list, _list));
}


@override
int get hashCode => Object.hash(runtimeType,const DeepCollectionEquality().hash(_list));

@override
String toString() {
  return 'HostEvent.usage(list: $list)';
}


}

/// @nodoc
abstract mixin class $HostEvent_UsageCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_UsageCopyWith(HostEvent_Usage value, $Res Function(HostEvent_Usage) _then) = _$HostEvent_UsageCopyWithImpl;
@useResult
$Res call({
 List<ToolUsage> list
});




}
/// @nodoc
class _$HostEvent_UsageCopyWithImpl<$Res>
    implements $HostEvent_UsageCopyWith<$Res> {
  _$HostEvent_UsageCopyWithImpl(this._self, this._then);

  final HostEvent_Usage _self;
  final $Res Function(HostEvent_Usage) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? list = null,}) {
  return _then(HostEvent_Usage(
list: null == list ? _self._list : list // ignore: cast_nullable_to_non_nullable
as List<ToolUsage>,
  ));
}


}

/// @nodoc


class HostEvent_Attached extends HostEvent {
  const HostEvent_Attached({required this.session, required this.rows, required this.cols}): super._();
  

 final  PlatformInt64 session;
 final  int rows;
 final  int cols;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_AttachedCopyWith<HostEvent_Attached> get copyWith => _$HostEvent_AttachedCopyWithImpl<HostEvent_Attached>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Attached&&(identical(other.session, session) || other.session == session)&&(identical(other.rows, rows) || other.rows == rows)&&(identical(other.cols, cols) || other.cols == cols));
}


@override
int get hashCode => Object.hash(runtimeType,session,rows,cols);

@override
String toString() {
  return 'HostEvent.attached(session: $session, rows: $rows, cols: $cols)';
}


}

/// @nodoc
abstract mixin class $HostEvent_AttachedCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_AttachedCopyWith(HostEvent_Attached value, $Res Function(HostEvent_Attached) _then) = _$HostEvent_AttachedCopyWithImpl;
@useResult
$Res call({
 PlatformInt64 session, int rows, int cols
});




}
/// @nodoc
class _$HostEvent_AttachedCopyWithImpl<$Res>
    implements $HostEvent_AttachedCopyWith<$Res> {
  _$HostEvent_AttachedCopyWithImpl(this._self, this._then);

  final HostEvent_Attached _self;
  final $Res Function(HostEvent_Attached) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? session = null,Object? rows = null,Object? cols = null,}) {
  return _then(HostEvent_Attached(
session: null == session ? _self.session : session // ignore: cast_nullable_to_non_nullable
as PlatformInt64,rows: null == rows ? _self.rows : rows // ignore: cast_nullable_to_non_nullable
as int,cols: null == cols ? _self.cols : cols // ignore: cast_nullable_to_non_nullable
as int,
  ));
}


}

/// @nodoc


class HostEvent_Snapshot extends HostEvent {
  const HostEvent_Snapshot({required this.data}): super._();
  

 final  Uint8List data;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_SnapshotCopyWith<HostEvent_Snapshot> get copyWith => _$HostEvent_SnapshotCopyWithImpl<HostEvent_Snapshot>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Snapshot&&const DeepCollectionEquality().equals(other.data, data));
}


@override
int get hashCode => Object.hash(runtimeType,const DeepCollectionEquality().hash(data));

@override
String toString() {
  return 'HostEvent.snapshot(data: $data)';
}


}

/// @nodoc
abstract mixin class $HostEvent_SnapshotCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_SnapshotCopyWith(HostEvent_Snapshot value, $Res Function(HostEvent_Snapshot) _then) = _$HostEvent_SnapshotCopyWithImpl;
@useResult
$Res call({
 Uint8List data
});




}
/// @nodoc
class _$HostEvent_SnapshotCopyWithImpl<$Res>
    implements $HostEvent_SnapshotCopyWith<$Res> {
  _$HostEvent_SnapshotCopyWithImpl(this._self, this._then);

  final HostEvent_Snapshot _self;
  final $Res Function(HostEvent_Snapshot) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? data = null,}) {
  return _then(HostEvent_Snapshot(
data: null == data ? _self.data : data // ignore: cast_nullable_to_non_nullable
as Uint8List,
  ));
}


}

/// @nodoc


class HostEvent_Output extends HostEvent {
  const HostEvent_Output({required this.data}): super._();
  

 final  Uint8List data;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_OutputCopyWith<HostEvent_Output> get copyWith => _$HostEvent_OutputCopyWithImpl<HostEvent_Output>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Output&&const DeepCollectionEquality().equals(other.data, data));
}


@override
int get hashCode => Object.hash(runtimeType,const DeepCollectionEquality().hash(data));

@override
String toString() {
  return 'HostEvent.output(data: $data)';
}


}

/// @nodoc
abstract mixin class $HostEvent_OutputCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_OutputCopyWith(HostEvent_Output value, $Res Function(HostEvent_Output) _then) = _$HostEvent_OutputCopyWithImpl;
@useResult
$Res call({
 Uint8List data
});




}
/// @nodoc
class _$HostEvent_OutputCopyWithImpl<$Res>
    implements $HostEvent_OutputCopyWith<$Res> {
  _$HostEvent_OutputCopyWithImpl(this._self, this._then);

  final HostEvent_Output _self;
  final $Res Function(HostEvent_Output) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? data = null,}) {
  return _then(HostEvent_Output(
data: null == data ? _self.data : data // ignore: cast_nullable_to_non_nullable
as Uint8List,
  ));
}


}

/// @nodoc


class HostEvent_Exited extends HostEvent {
  const HostEvent_Exited({required this.session, this.code}): super._();
  

 final  PlatformInt64 session;
 final  int? code;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_ExitedCopyWith<HostEvent_Exited> get copyWith => _$HostEvent_ExitedCopyWithImpl<HostEvent_Exited>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Exited&&(identical(other.session, session) || other.session == session)&&(identical(other.code, code) || other.code == code));
}


@override
int get hashCode => Object.hash(runtimeType,session,code);

@override
String toString() {
  return 'HostEvent.exited(session: $session, code: $code)';
}


}

/// @nodoc
abstract mixin class $HostEvent_ExitedCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_ExitedCopyWith(HostEvent_Exited value, $Res Function(HostEvent_Exited) _then) = _$HostEvent_ExitedCopyWithImpl;
@useResult
$Res call({
 PlatformInt64 session, int? code
});




}
/// @nodoc
class _$HostEvent_ExitedCopyWithImpl<$Res>
    implements $HostEvent_ExitedCopyWith<$Res> {
  _$HostEvent_ExitedCopyWithImpl(this._self, this._then);

  final HostEvent_Exited _self;
  final $Res Function(HostEvent_Exited) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? session = null,Object? code = freezed,}) {
  return _then(HostEvent_Exited(
session: null == session ? _self.session : session // ignore: cast_nullable_to_non_nullable
as PlatformInt64,code: freezed == code ? _self.code : code // ignore: cast_nullable_to_non_nullable
as int?,
  ));
}


}

/// @nodoc


class HostEvent_Detached extends HostEvent {
  const HostEvent_Detached(): super._();
  






@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Detached);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
  return 'HostEvent.detached()';
}


}




/// @nodoc


class HostEvent_Error extends HostEvent {
  const HostEvent_Error({required this.message}): super._();
  

 final  String message;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_ErrorCopyWith<HostEvent_Error> get copyWith => _$HostEvent_ErrorCopyWithImpl<HostEvent_Error>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Error&&(identical(other.message, message) || other.message == message));
}


@override
int get hashCode => Object.hash(runtimeType,message);

@override
String toString() {
  return 'HostEvent.error(message: $message)';
}


}

/// @nodoc
abstract mixin class $HostEvent_ErrorCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_ErrorCopyWith(HostEvent_Error value, $Res Function(HostEvent_Error) _then) = _$HostEvent_ErrorCopyWithImpl;
@useResult
$Res call({
 String message
});




}
/// @nodoc
class _$HostEvent_ErrorCopyWithImpl<$Res>
    implements $HostEvent_ErrorCopyWith<$Res> {
  _$HostEvent_ErrorCopyWithImpl(this._self, this._then);

  final HostEvent_Error _self;
  final $Res Function(HostEvent_Error) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? message = null,}) {
  return _then(HostEvent_Error(
message: null == message ? _self.message : message // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class HostEvent_SwitchFailed extends HostEvent {
  const HostEvent_SwitchFailed({required this.message}): super._();
  

 final  String message;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_SwitchFailedCopyWith<HostEvent_SwitchFailed> get copyWith => _$HostEvent_SwitchFailedCopyWithImpl<HostEvent_SwitchFailed>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_SwitchFailed&&(identical(other.message, message) || other.message == message));
}


@override
int get hashCode => Object.hash(runtimeType,message);

@override
String toString() {
  return 'HostEvent.switchFailed(message: $message)';
}


}

/// @nodoc
abstract mixin class $HostEvent_SwitchFailedCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_SwitchFailedCopyWith(HostEvent_SwitchFailed value, $Res Function(HostEvent_SwitchFailed) _then) = _$HostEvent_SwitchFailedCopyWithImpl;
@useResult
$Res call({
 String message
});




}
/// @nodoc
class _$HostEvent_SwitchFailedCopyWithImpl<$Res>
    implements $HostEvent_SwitchFailedCopyWith<$Res> {
  _$HostEvent_SwitchFailedCopyWithImpl(this._self, this._then);

  final HostEvent_SwitchFailed _self;
  final $Res Function(HostEvent_SwitchFailed) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? message = null,}) {
  return _then(HostEvent_SwitchFailed(
message: null == message ? _self.message : message // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class HostEvent_GithubRepos extends HostEvent {
  const HostEvent_GithubRepos({required this.id, required final  List<GithubRepo> repos, this.error}): _repos = repos,super._();
  

 final  PlatformInt64 id;
 final  List<GithubRepo> _repos;
 List<GithubRepo> get repos {
  if (_repos is EqualUnmodifiableListView) return _repos;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_repos);
}

 final  String? error;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_GithubReposCopyWith<HostEvent_GithubRepos> get copyWith => _$HostEvent_GithubReposCopyWithImpl<HostEvent_GithubRepos>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_GithubRepos&&(identical(other.id, id) || other.id == id)&&const DeepCollectionEquality().equals(other._repos, _repos)&&(identical(other.error, error) || other.error == error));
}


@override
int get hashCode => Object.hash(runtimeType,id,const DeepCollectionEquality().hash(_repos),error);

@override
String toString() {
  return 'HostEvent.githubRepos(id: $id, repos: $repos, error: $error)';
}


}

/// @nodoc
abstract mixin class $HostEvent_GithubReposCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_GithubReposCopyWith(HostEvent_GithubRepos value, $Res Function(HostEvent_GithubRepos) _then) = _$HostEvent_GithubReposCopyWithImpl;
@useResult
$Res call({
 PlatformInt64 id, List<GithubRepo> repos, String? error
});




}
/// @nodoc
class _$HostEvent_GithubReposCopyWithImpl<$Res>
    implements $HostEvent_GithubReposCopyWith<$Res> {
  _$HostEvent_GithubReposCopyWithImpl(this._self, this._then);

  final HostEvent_GithubRepos _self;
  final $Res Function(HostEvent_GithubRepos) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? id = null,Object? repos = null,Object? error = freezed,}) {
  return _then(HostEvent_GithubRepos(
id: null == id ? _self.id : id // ignore: cast_nullable_to_non_nullable
as PlatformInt64,repos: null == repos ? _self._repos : repos // ignore: cast_nullable_to_non_nullable
as List<GithubRepo>,error: freezed == error ? _self.error : error // ignore: cast_nullable_to_non_nullable
as String?,
  ));
}


}

/// @nodoc


class HostEvent_Cloned extends HostEvent {
  const HostEvent_Cloned({required this.id, this.path, this.error}): super._();
  

 final  PlatformInt64 id;
 final  String? path;
 final  String? error;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_ClonedCopyWith<HostEvent_Cloned> get copyWith => _$HostEvent_ClonedCopyWithImpl<HostEvent_Cloned>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Cloned&&(identical(other.id, id) || other.id == id)&&(identical(other.path, path) || other.path == path)&&(identical(other.error, error) || other.error == error));
}


@override
int get hashCode => Object.hash(runtimeType,id,path,error);

@override
String toString() {
  return 'HostEvent.cloned(id: $id, path: $path, error: $error)';
}


}

/// @nodoc
abstract mixin class $HostEvent_ClonedCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_ClonedCopyWith(HostEvent_Cloned value, $Res Function(HostEvent_Cloned) _then) = _$HostEvent_ClonedCopyWithImpl;
@useResult
$Res call({
 PlatformInt64 id, String? path, String? error
});




}
/// @nodoc
class _$HostEvent_ClonedCopyWithImpl<$Res>
    implements $HostEvent_ClonedCopyWith<$Res> {
  _$HostEvent_ClonedCopyWithImpl(this._self, this._then);

  final HostEvent_Cloned _self;
  final $Res Function(HostEvent_Cloned) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? id = null,Object? path = freezed,Object? error = freezed,}) {
  return _then(HostEvent_Cloned(
id: null == id ? _self.id : id // ignore: cast_nullable_to_non_nullable
as PlatformInt64,path: freezed == path ? _self.path : path // ignore: cast_nullable_to_non_nullable
as String?,error: freezed == error ? _self.error : error // ignore: cast_nullable_to_non_nullable
as String?,
  ));
}


}

/// @nodoc


class HostEvent_Browse extends HostEvent {
  const HostEvent_Browse({required this.path, this.parent, required final  List<String> dirs, required this.truncated}): _dirs = dirs,super._();
  

 final  String path;
 final  String? parent;
 final  List<String> _dirs;
 List<String> get dirs {
  if (_dirs is EqualUnmodifiableListView) return _dirs;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_dirs);
}

 final  bool truncated;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_BrowseCopyWith<HostEvent_Browse> get copyWith => _$HostEvent_BrowseCopyWithImpl<HostEvent_Browse>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Browse&&(identical(other.path, path) || other.path == path)&&(identical(other.parent, parent) || other.parent == parent)&&const DeepCollectionEquality().equals(other._dirs, _dirs)&&(identical(other.truncated, truncated) || other.truncated == truncated));
}


@override
int get hashCode => Object.hash(runtimeType,path,parent,const DeepCollectionEquality().hash(_dirs),truncated);

@override
String toString() {
  return 'HostEvent.browse(path: $path, parent: $parent, dirs: $dirs, truncated: $truncated)';
}


}

/// @nodoc
abstract mixin class $HostEvent_BrowseCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_BrowseCopyWith(HostEvent_Browse value, $Res Function(HostEvent_Browse) _then) = _$HostEvent_BrowseCopyWithImpl;
@useResult
$Res call({
 String path, String? parent, List<String> dirs, bool truncated
});




}
/// @nodoc
class _$HostEvent_BrowseCopyWithImpl<$Res>
    implements $HostEvent_BrowseCopyWith<$Res> {
  _$HostEvent_BrowseCopyWithImpl(this._self, this._then);

  final HostEvent_Browse _self;
  final $Res Function(HostEvent_Browse) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? path = null,Object? parent = freezed,Object? dirs = null,Object? truncated = null,}) {
  return _then(HostEvent_Browse(
path: null == path ? _self.path : path // ignore: cast_nullable_to_non_nullable
as String,parent: freezed == parent ? _self.parent : parent // ignore: cast_nullable_to_non_nullable
as String?,dirs: null == dirs ? _self._dirs : dirs // ignore: cast_nullable_to_non_nullable
as List<String>,truncated: null == truncated ? _self.truncated : truncated // ignore: cast_nullable_to_non_nullable
as bool,
  ));
}


}

/// @nodoc


class HostEvent_ImageUploaded extends HostEvent {
  const HostEvent_ImageUploaded({required this.id, this.path, this.error}): super._();
  

 final  PlatformInt64 id;
 final  String? path;
 final  String? error;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_ImageUploadedCopyWith<HostEvent_ImageUploaded> get copyWith => _$HostEvent_ImageUploadedCopyWithImpl<HostEvent_ImageUploaded>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_ImageUploaded&&(identical(other.id, id) || other.id == id)&&(identical(other.path, path) || other.path == path)&&(identical(other.error, error) || other.error == error));
}


@override
int get hashCode => Object.hash(runtimeType,id,path,error);

@override
String toString() {
  return 'HostEvent.imageUploaded(id: $id, path: $path, error: $error)';
}


}

/// @nodoc
abstract mixin class $HostEvent_ImageUploadedCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_ImageUploadedCopyWith(HostEvent_ImageUploaded value, $Res Function(HostEvent_ImageUploaded) _then) = _$HostEvent_ImageUploadedCopyWithImpl;
@useResult
$Res call({
 PlatformInt64 id, String? path, String? error
});




}
/// @nodoc
class _$HostEvent_ImageUploadedCopyWithImpl<$Res>
    implements $HostEvent_ImageUploadedCopyWith<$Res> {
  _$HostEvent_ImageUploadedCopyWithImpl(this._self, this._then);

  final HostEvent_ImageUploaded _self;
  final $Res Function(HostEvent_ImageUploaded) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? id = null,Object? path = freezed,Object? error = freezed,}) {
  return _then(HostEvent_ImageUploaded(
id: null == id ? _self.id : id // ignore: cast_nullable_to_non_nullable
as PlatformInt64,path: freezed == path ? _self.path : path // ignore: cast_nullable_to_non_nullable
as String?,error: freezed == error ? _self.error : error // ignore: cast_nullable_to_non_nullable
as String?,
  ));
}


}

/// @nodoc


class HostEvent_Projects extends HostEvent {
  const HostEvent_Projects({required final  List<ProjectInfo> list}): _list = list,super._();
  

 final  List<ProjectInfo> _list;
 List<ProjectInfo> get list {
  if (_list is EqualUnmodifiableListView) return _list;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_list);
}


/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_ProjectsCopyWith<HostEvent_Projects> get copyWith => _$HostEvent_ProjectsCopyWithImpl<HostEvent_Projects>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Projects&&const DeepCollectionEquality().equals(other._list, _list));
}


@override
int get hashCode => Object.hash(runtimeType,const DeepCollectionEquality().hash(_list));

@override
String toString() {
  return 'HostEvent.projects(list: $list)';
}


}

/// @nodoc
abstract mixin class $HostEvent_ProjectsCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_ProjectsCopyWith(HostEvent_Projects value, $Res Function(HostEvent_Projects) _then) = _$HostEvent_ProjectsCopyWithImpl;
@useResult
$Res call({
 List<ProjectInfo> list
});




}
/// @nodoc
class _$HostEvent_ProjectsCopyWithImpl<$Res>
    implements $HostEvent_ProjectsCopyWith<$Res> {
  _$HostEvent_ProjectsCopyWithImpl(this._self, this._then);

  final HostEvent_Projects _self;
  final $Res Function(HostEvent_Projects) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? list = null,}) {
  return _then(HostEvent_Projects(
list: null == list ? _self._list : list // ignore: cast_nullable_to_non_nullable
as List<ProjectInfo>,
  ));
}


}

/// @nodoc


class HostEvent_Dir extends HostEvent {
  const HostEvent_Dir({required this.project, required this.path, required final  List<DirEntry> entries}): _entries = entries,super._();
  

 final  String project;
 final  String path;
 final  List<DirEntry> _entries;
 List<DirEntry> get entries {
  if (_entries is EqualUnmodifiableListView) return _entries;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_entries);
}


/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_DirCopyWith<HostEvent_Dir> get copyWith => _$HostEvent_DirCopyWithImpl<HostEvent_Dir>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Dir&&(identical(other.project, project) || other.project == project)&&(identical(other.path, path) || other.path == path)&&const DeepCollectionEquality().equals(other._entries, _entries));
}


@override
int get hashCode => Object.hash(runtimeType,project,path,const DeepCollectionEquality().hash(_entries));

@override
String toString() {
  return 'HostEvent.dir(project: $project, path: $path, entries: $entries)';
}


}

/// @nodoc
abstract mixin class $HostEvent_DirCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_DirCopyWith(HostEvent_Dir value, $Res Function(HostEvent_Dir) _then) = _$HostEvent_DirCopyWithImpl;
@useResult
$Res call({
 String project, String path, List<DirEntry> entries
});




}
/// @nodoc
class _$HostEvent_DirCopyWithImpl<$Res>
    implements $HostEvent_DirCopyWith<$Res> {
  _$HostEvent_DirCopyWithImpl(this._self, this._then);

  final HostEvent_Dir _self;
  final $Res Function(HostEvent_Dir) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? project = null,Object? path = null,Object? entries = null,}) {
  return _then(HostEvent_Dir(
project: null == project ? _self.project : project // ignore: cast_nullable_to_non_nullable
as String,path: null == path ? _self.path : path // ignore: cast_nullable_to_non_nullable
as String,entries: null == entries ? _self._entries : entries // ignore: cast_nullable_to_non_nullable
as List<DirEntry>,
  ));
}


}

/// @nodoc


class HostEvent_File extends HostEvent {
  const HostEvent_File({required this.project, required this.path, required this.size, required this.truncated, required this.binary, required this.data, required this.rev}): super._();
  

 final  String project;
 final  String path;
 final  BigInt size;
 final  bool truncated;
 final  bool binary;
 final  Uint8List data;
 final  String rev;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_FileCopyWith<HostEvent_File> get copyWith => _$HostEvent_FileCopyWithImpl<HostEvent_File>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_File&&(identical(other.project, project) || other.project == project)&&(identical(other.path, path) || other.path == path)&&(identical(other.size, size) || other.size == size)&&(identical(other.truncated, truncated) || other.truncated == truncated)&&(identical(other.binary, binary) || other.binary == binary)&&const DeepCollectionEquality().equals(other.data, data)&&(identical(other.rev, rev) || other.rev == rev));
}


@override
int get hashCode => Object.hash(runtimeType,project,path,size,truncated,binary,const DeepCollectionEquality().hash(data),rev);

@override
String toString() {
  return 'HostEvent.file(project: $project, path: $path, size: $size, truncated: $truncated, binary: $binary, data: $data, rev: $rev)';
}


}

/// @nodoc
abstract mixin class $HostEvent_FileCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_FileCopyWith(HostEvent_File value, $Res Function(HostEvent_File) _then) = _$HostEvent_FileCopyWithImpl;
@useResult
$Res call({
 String project, String path, BigInt size, bool truncated, bool binary, Uint8List data, String rev
});




}
/// @nodoc
class _$HostEvent_FileCopyWithImpl<$Res>
    implements $HostEvent_FileCopyWith<$Res> {
  _$HostEvent_FileCopyWithImpl(this._self, this._then);

  final HostEvent_File _self;
  final $Res Function(HostEvent_File) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? project = null,Object? path = null,Object? size = null,Object? truncated = null,Object? binary = null,Object? data = null,Object? rev = null,}) {
  return _then(HostEvent_File(
project: null == project ? _self.project : project // ignore: cast_nullable_to_non_nullable
as String,path: null == path ? _self.path : path // ignore: cast_nullable_to_non_nullable
as String,size: null == size ? _self.size : size // ignore: cast_nullable_to_non_nullable
as BigInt,truncated: null == truncated ? _self.truncated : truncated // ignore: cast_nullable_to_non_nullable
as bool,binary: null == binary ? _self.binary : binary // ignore: cast_nullable_to_non_nullable
as bool,data: null == data ? _self.data : data // ignore: cast_nullable_to_non_nullable
as Uint8List,rev: null == rev ? _self.rev : rev // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class HostEvent_Written extends HostEvent {
  const HostEvent_Written({required this.project, required this.path, required this.size, required this.rev}): super._();
  

 final  String project;
 final  String path;
 final  BigInt size;
 final  String rev;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_WrittenCopyWith<HostEvent_Written> get copyWith => _$HostEvent_WrittenCopyWithImpl<HostEvent_Written>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Written&&(identical(other.project, project) || other.project == project)&&(identical(other.path, path) || other.path == path)&&(identical(other.size, size) || other.size == size)&&(identical(other.rev, rev) || other.rev == rev));
}


@override
int get hashCode => Object.hash(runtimeType,project,path,size,rev);

@override
String toString() {
  return 'HostEvent.written(project: $project, path: $path, size: $size, rev: $rev)';
}


}

/// @nodoc
abstract mixin class $HostEvent_WrittenCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_WrittenCopyWith(HostEvent_Written value, $Res Function(HostEvent_Written) _then) = _$HostEvent_WrittenCopyWithImpl;
@useResult
$Res call({
 String project, String path, BigInt size, String rev
});




}
/// @nodoc
class _$HostEvent_WrittenCopyWithImpl<$Res>
    implements $HostEvent_WrittenCopyWith<$Res> {
  _$HostEvent_WrittenCopyWithImpl(this._self, this._then);

  final HostEvent_Written _self;
  final $Res Function(HostEvent_Written) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? project = null,Object? path = null,Object? size = null,Object? rev = null,}) {
  return _then(HostEvent_Written(
project: null == project ? _self.project : project // ignore: cast_nullable_to_non_nullable
as String,path: null == path ? _self.path : path // ignore: cast_nullable_to_non_nullable
as String,size: null == size ? _self.size : size // ignore: cast_nullable_to_non_nullable
as BigInt,rev: null == rev ? _self.rev : rev // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class HostEvent_Bytes extends HostEvent {
  const HostEvent_Bytes({required this.project, required this.path, required this.offset, required this.data, required this.total}): super._();
  

 final  String project;
 final  String path;
 final  BigInt offset;
 final  Uint8List data;
 final  BigInt total;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_BytesCopyWith<HostEvent_Bytes> get copyWith => _$HostEvent_BytesCopyWithImpl<HostEvent_Bytes>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Bytes&&(identical(other.project, project) || other.project == project)&&(identical(other.path, path) || other.path == path)&&(identical(other.offset, offset) || other.offset == offset)&&const DeepCollectionEquality().equals(other.data, data)&&(identical(other.total, total) || other.total == total));
}


@override
int get hashCode => Object.hash(runtimeType,project,path,offset,const DeepCollectionEquality().hash(data),total);

@override
String toString() {
  return 'HostEvent.bytes(project: $project, path: $path, offset: $offset, data: $data, total: $total)';
}


}

/// @nodoc
abstract mixin class $HostEvent_BytesCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_BytesCopyWith(HostEvent_Bytes value, $Res Function(HostEvent_Bytes) _then) = _$HostEvent_BytesCopyWithImpl;
@useResult
$Res call({
 String project, String path, BigInt offset, Uint8List data, BigInt total
});




}
/// @nodoc
class _$HostEvent_BytesCopyWithImpl<$Res>
    implements $HostEvent_BytesCopyWith<$Res> {
  _$HostEvent_BytesCopyWithImpl(this._self, this._then);

  final HostEvent_Bytes _self;
  final $Res Function(HostEvent_Bytes) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? project = null,Object? path = null,Object? offset = null,Object? data = null,Object? total = null,}) {
  return _then(HostEvent_Bytes(
project: null == project ? _self.project : project // ignore: cast_nullable_to_non_nullable
as String,path: null == path ? _self.path : path // ignore: cast_nullable_to_non_nullable
as String,offset: null == offset ? _self.offset : offset // ignore: cast_nullable_to_non_nullable
as BigInt,data: null == data ? _self.data : data // ignore: cast_nullable_to_non_nullable
as Uint8List,total: null == total ? _self.total : total // ignore: cast_nullable_to_non_nullable
as BigInt,
  ));
}


}

/// @nodoc


class HostEvent_GitStatus extends HostEvent {
  const HostEvent_GitStatus({required this.project, required this.text}): super._();
  

 final  String project;
 final  String text;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_GitStatusCopyWith<HostEvent_GitStatus> get copyWith => _$HostEvent_GitStatusCopyWithImpl<HostEvent_GitStatus>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_GitStatus&&(identical(other.project, project) || other.project == project)&&(identical(other.text, text) || other.text == text));
}


@override
int get hashCode => Object.hash(runtimeType,project,text);

@override
String toString() {
  return 'HostEvent.gitStatus(project: $project, text: $text)';
}


}

/// @nodoc
abstract mixin class $HostEvent_GitStatusCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_GitStatusCopyWith(HostEvent_GitStatus value, $Res Function(HostEvent_GitStatus) _then) = _$HostEvent_GitStatusCopyWithImpl;
@useResult
$Res call({
 String project, String text
});




}
/// @nodoc
class _$HostEvent_GitStatusCopyWithImpl<$Res>
    implements $HostEvent_GitStatusCopyWith<$Res> {
  _$HostEvent_GitStatusCopyWithImpl(this._self, this._then);

  final HostEvent_GitStatus _self;
  final $Res Function(HostEvent_GitStatus) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? project = null,Object? text = null,}) {
  return _then(HostEvent_GitStatus(
project: null == project ? _self.project : project // ignore: cast_nullable_to_non_nullable
as String,text: null == text ? _self.text : text // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class HostEvent_GitDiff extends HostEvent {
  const HostEvent_GitDiff({required this.project, this.path, required this.text, required this.truncated}): super._();
  

 final  String project;
 final  String? path;
 final  String text;
 final  bool truncated;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_GitDiffCopyWith<HostEvent_GitDiff> get copyWith => _$HostEvent_GitDiffCopyWithImpl<HostEvent_GitDiff>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_GitDiff&&(identical(other.project, project) || other.project == project)&&(identical(other.path, path) || other.path == path)&&(identical(other.text, text) || other.text == text)&&(identical(other.truncated, truncated) || other.truncated == truncated));
}


@override
int get hashCode => Object.hash(runtimeType,project,path,text,truncated);

@override
String toString() {
  return 'HostEvent.gitDiff(project: $project, path: $path, text: $text, truncated: $truncated)';
}


}

/// @nodoc
abstract mixin class $HostEvent_GitDiffCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_GitDiffCopyWith(HostEvent_GitDiff value, $Res Function(HostEvent_GitDiff) _then) = _$HostEvent_GitDiffCopyWithImpl;
@useResult
$Res call({
 String project, String? path, String text, bool truncated
});




}
/// @nodoc
class _$HostEvent_GitDiffCopyWithImpl<$Res>
    implements $HostEvent_GitDiffCopyWith<$Res> {
  _$HostEvent_GitDiffCopyWithImpl(this._self, this._then);

  final HostEvent_GitDiff _self;
  final $Res Function(HostEvent_GitDiff) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? project = null,Object? path = freezed,Object? text = null,Object? truncated = null,}) {
  return _then(HostEvent_GitDiff(
project: null == project ? _self.project : project // ignore: cast_nullable_to_non_nullable
as String,path: freezed == path ? _self.path : path // ignore: cast_nullable_to_non_nullable
as String?,text: null == text ? _self.text : text // ignore: cast_nullable_to_non_nullable
as String,truncated: null == truncated ? _self.truncated : truncated // ignore: cast_nullable_to_non_nullable
as bool,
  ));
}


}

/// @nodoc


class HostEvent_Closed extends HostEvent {
  const HostEvent_Closed({required this.reason}): super._();
  

 final  String reason;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_ClosedCopyWith<HostEvent_Closed> get copyWith => _$HostEvent_ClosedCopyWithImpl<HostEvent_Closed>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_Closed&&(identical(other.reason, reason) || other.reason == reason));
}


@override
int get hashCode => Object.hash(runtimeType,reason);

@override
String toString() {
  return 'HostEvent.closed(reason: $reason)';
}


}

/// @nodoc
abstract mixin class $HostEvent_ClosedCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_ClosedCopyWith(HostEvent_Closed value, $Res Function(HostEvent_Closed) _then) = _$HostEvent_ClosedCopyWithImpl;
@useResult
$Res call({
 String reason
});




}
/// @nodoc
class _$HostEvent_ClosedCopyWithImpl<$Res>
    implements $HostEvent_ClosedCopyWith<$Res> {
  _$HostEvent_ClosedCopyWithImpl(this._self, this._then);

  final HostEvent_Closed _self;
  final $Res Function(HostEvent_Closed) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? reason = null,}) {
  return _then(HostEvent_Closed(
reason: null == reason ? _self.reason : reason // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class HostEvent_SessionWaiting extends HostEvent {
  const HostEvent_SessionWaiting({this.session, required this.tool, required this.cwd}): super._();
  

 final  PlatformInt64? session;
 final  String tool;
 final  String cwd;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_SessionWaitingCopyWith<HostEvent_SessionWaiting> get copyWith => _$HostEvent_SessionWaitingCopyWithImpl<HostEvent_SessionWaiting>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_SessionWaiting&&(identical(other.session, session) || other.session == session)&&(identical(other.tool, tool) || other.tool == tool)&&(identical(other.cwd, cwd) || other.cwd == cwd));
}


@override
int get hashCode => Object.hash(runtimeType,session,tool,cwd);

@override
String toString() {
  return 'HostEvent.sessionWaiting(session: $session, tool: $tool, cwd: $cwd)';
}


}

/// @nodoc
abstract mixin class $HostEvent_SessionWaitingCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_SessionWaitingCopyWith(HostEvent_SessionWaiting value, $Res Function(HostEvent_SessionWaiting) _then) = _$HostEvent_SessionWaitingCopyWithImpl;
@useResult
$Res call({
 PlatformInt64? session, String tool, String cwd
});




}
/// @nodoc
class _$HostEvent_SessionWaitingCopyWithImpl<$Res>
    implements $HostEvent_SessionWaitingCopyWith<$Res> {
  _$HostEvent_SessionWaitingCopyWithImpl(this._self, this._then);

  final HostEvent_SessionWaiting _self;
  final $Res Function(HostEvent_SessionWaiting) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? session = freezed,Object? tool = null,Object? cwd = null,}) {
  return _then(HostEvent_SessionWaiting(
session: freezed == session ? _self.session : session // ignore: cast_nullable_to_non_nullable
as PlatformInt64?,tool: null == tool ? _self.tool : tool // ignore: cast_nullable_to_non_nullable
as String,cwd: null == cwd ? _self.cwd : cwd // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class HostEvent_HistoryPage extends HostEvent {
  const HostEvent_HistoryPage({required this.start, required this.data, required this.hasMore, this.snapshot}): super._();
  

 final  BigInt start;
 final  Uint8List data;
 final  bool hasMore;
 final  Uint8List? snapshot;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$HostEvent_HistoryPageCopyWith<HostEvent_HistoryPage> get copyWith => _$HostEvent_HistoryPageCopyWithImpl<HostEvent_HistoryPage>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is HostEvent_HistoryPage&&(identical(other.start, start) || other.start == start)&&const DeepCollectionEquality().equals(other.data, data)&&(identical(other.hasMore, hasMore) || other.hasMore == hasMore)&&const DeepCollectionEquality().equals(other.snapshot, snapshot));
}


@override
int get hashCode => Object.hash(runtimeType,start,const DeepCollectionEquality().hash(data),hasMore,const DeepCollectionEquality().hash(snapshot));

@override
String toString() {
  return 'HostEvent.historyPage(start: $start, data: $data, hasMore: $hasMore, snapshot: $snapshot)';
}


}

/// @nodoc
abstract mixin class $HostEvent_HistoryPageCopyWith<$Res> implements $HostEventCopyWith<$Res> {
  factory $HostEvent_HistoryPageCopyWith(HostEvent_HistoryPage value, $Res Function(HostEvent_HistoryPage) _then) = _$HostEvent_HistoryPageCopyWithImpl;
@useResult
$Res call({
 BigInt start, Uint8List data, bool hasMore, Uint8List? snapshot
});




}
/// @nodoc
class _$HostEvent_HistoryPageCopyWithImpl<$Res>
    implements $HostEvent_HistoryPageCopyWith<$Res> {
  _$HostEvent_HistoryPageCopyWithImpl(this._self, this._then);

  final HostEvent_HistoryPage _self;
  final $Res Function(HostEvent_HistoryPage) _then;

/// Create a copy of HostEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? start = null,Object? data = null,Object? hasMore = null,Object? snapshot = freezed,}) {
  return _then(HostEvent_HistoryPage(
start: null == start ? _self.start : start // ignore: cast_nullable_to_non_nullable
as BigInt,data: null == data ? _self.data : data // ignore: cast_nullable_to_non_nullable
as Uint8List,hasMore: null == hasMore ? _self.hasMore : hasMore // ignore: cast_nullable_to_non_nullable
as bool,snapshot: freezed == snapshot ? _self.snapshot : snapshot // ignore: cast_nullable_to_non_nullable
as Uint8List?,
  ));
}


}

// dart format on
