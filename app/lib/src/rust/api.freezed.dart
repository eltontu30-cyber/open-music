// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'api.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$AudioCommandDto {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is AudioCommandDto);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'AudioCommandDto()';
}


}

/// @nodoc
class $AudioCommandDtoCopyWith<$Res>  {
$AudioCommandDtoCopyWith(AudioCommandDto _, $Res Function(AudioCommandDto) __);
}


/// Adds pattern-matching-related methods to [AudioCommandDto].
extension AudioCommandDtoPatterns on AudioCommandDto {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( AudioCommandDto_Pause value)?  pause,TResult Function( AudioCommandDto_Resume value)?  resume,TResult Function( AudioCommandDto_Stop value)?  stop,TResult Function( AudioCommandDto_SeekMs value)?  seekMs,TResult Function( AudioCommandDto_SetVolume value)?  setVolume,required TResult orElse(),}){
final _that = this;
switch (_that) {
case AudioCommandDto_Pause() when pause != null:
return pause(_that);case AudioCommandDto_Resume() when resume != null:
return resume(_that);case AudioCommandDto_Stop() when stop != null:
return stop(_that);case AudioCommandDto_SeekMs() when seekMs != null:
return seekMs(_that);case AudioCommandDto_SetVolume() when setVolume != null:
return setVolume(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( AudioCommandDto_Pause value)  pause,required TResult Function( AudioCommandDto_Resume value)  resume,required TResult Function( AudioCommandDto_Stop value)  stop,required TResult Function( AudioCommandDto_SeekMs value)  seekMs,required TResult Function( AudioCommandDto_SetVolume value)  setVolume,}){
final _that = this;
switch (_that) {
case AudioCommandDto_Pause():
return pause(_that);case AudioCommandDto_Resume():
return resume(_that);case AudioCommandDto_Stop():
return stop(_that);case AudioCommandDto_SeekMs():
return seekMs(_that);case AudioCommandDto_SetVolume():
return setVolume(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( AudioCommandDto_Pause value)?  pause,TResult? Function( AudioCommandDto_Resume value)?  resume,TResult? Function( AudioCommandDto_Stop value)?  stop,TResult? Function( AudioCommandDto_SeekMs value)?  seekMs,TResult? Function( AudioCommandDto_SetVolume value)?  setVolume,}){
final _that = this;
switch (_that) {
case AudioCommandDto_Pause() when pause != null:
return pause(_that);case AudioCommandDto_Resume() when resume != null:
return resume(_that);case AudioCommandDto_Stop() when stop != null:
return stop(_that);case AudioCommandDto_SeekMs() when seekMs != null:
return seekMs(_that);case AudioCommandDto_SetVolume() when setVolume != null:
return setVolume(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  pause,TResult Function()?  resume,TResult Function()?  stop,TResult Function( BigInt positionMs)?  seekMs,TResult Function( double volume)?  setVolume,required TResult orElse(),}) {final _that = this;
switch (_that) {
case AudioCommandDto_Pause() when pause != null:
return pause();case AudioCommandDto_Resume() when resume != null:
return resume();case AudioCommandDto_Stop() when stop != null:
return stop();case AudioCommandDto_SeekMs() when seekMs != null:
return seekMs(_that.positionMs);case AudioCommandDto_SetVolume() when setVolume != null:
return setVolume(_that.volume);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  pause,required TResult Function()  resume,required TResult Function()  stop,required TResult Function( BigInt positionMs)  seekMs,required TResult Function( double volume)  setVolume,}) {final _that = this;
switch (_that) {
case AudioCommandDto_Pause():
return pause();case AudioCommandDto_Resume():
return resume();case AudioCommandDto_Stop():
return stop();case AudioCommandDto_SeekMs():
return seekMs(_that.positionMs);case AudioCommandDto_SetVolume():
return setVolume(_that.volume);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  pause,TResult? Function()?  resume,TResult? Function()?  stop,TResult? Function( BigInt positionMs)?  seekMs,TResult? Function( double volume)?  setVolume,}) {final _that = this;
switch (_that) {
case AudioCommandDto_Pause() when pause != null:
return pause();case AudioCommandDto_Resume() when resume != null:
return resume();case AudioCommandDto_Stop() when stop != null:
return stop();case AudioCommandDto_SeekMs() when seekMs != null:
return seekMs(_that.positionMs);case AudioCommandDto_SetVolume() when setVolume != null:
return setVolume(_that.volume);case _:
  return null;

}
}

}

/// @nodoc


class AudioCommandDto_Pause extends AudioCommandDto {
  const AudioCommandDto_Pause(): super._();
  






@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is AudioCommandDto_Pause);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'AudioCommandDto.pause()';
}


}




/// @nodoc


class AudioCommandDto_Resume extends AudioCommandDto {
  const AudioCommandDto_Resume(): super._();
  






@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is AudioCommandDto_Resume);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'AudioCommandDto.resume()';
}


}




/// @nodoc


class AudioCommandDto_Stop extends AudioCommandDto {
  const AudioCommandDto_Stop(): super._();
  






@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is AudioCommandDto_Stop);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'AudioCommandDto.stop()';
}


}




/// @nodoc


class AudioCommandDto_SeekMs extends AudioCommandDto {
  const AudioCommandDto_SeekMs({required this.positionMs}): super._();
  

 final  BigInt positionMs;

/// Create a copy of AudioCommandDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$AudioCommandDto_SeekMsCopyWith<AudioCommandDto_SeekMs> get copyWith => _$AudioCommandDto_SeekMsCopyWithImpl<AudioCommandDto_SeekMs>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is AudioCommandDto_SeekMs&&(identical(other.positionMs, positionMs) || other.positionMs == positionMs));
}


@override
int get hashCode {
    return Object.hash(runtimeType,positionMs);
}

@override
String toString() {
    return 'AudioCommandDto.seekMs(positionMs: $positionMs)';
}


}

/// @nodoc
abstract mixin class $AudioCommandDto_SeekMsCopyWith<$Res> implements $AudioCommandDtoCopyWith<$Res> {
  factory $AudioCommandDto_SeekMsCopyWith(AudioCommandDto_SeekMs value, $Res Function(AudioCommandDto_SeekMs) _then) = _$AudioCommandDto_SeekMsCopyWithImpl;
@useResult
$Res call({
 BigInt positionMs
});




}
/// @nodoc
class _$AudioCommandDto_SeekMsCopyWithImpl<$Res>
    implements $AudioCommandDto_SeekMsCopyWith<$Res> {
  _$AudioCommandDto_SeekMsCopyWithImpl(this._self, this._then);

  final AudioCommandDto_SeekMs _self;
  final $Res Function(AudioCommandDto_SeekMs) _then;

/// Create a copy of AudioCommandDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? positionMs = null,}) {
  return _then(AudioCommandDto_SeekMs(
positionMs: null == positionMs ? _self.positionMs : positionMs // ignore: cast_nullable_to_non_nullable
as BigInt,
  ));
}


}

/// @nodoc


class AudioCommandDto_SetVolume extends AudioCommandDto {
  const AudioCommandDto_SetVolume({required this.volume}): super._();
  

 final  double volume;

/// Create a copy of AudioCommandDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$AudioCommandDto_SetVolumeCopyWith<AudioCommandDto_SetVolume> get copyWith => _$AudioCommandDto_SetVolumeCopyWithImpl<AudioCommandDto_SetVolume>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is AudioCommandDto_SetVolume&&(identical(other.volume, volume) || other.volume == volume));
}


@override
int get hashCode {
    return Object.hash(runtimeType,volume);
}

@override
String toString() {
    return 'AudioCommandDto.setVolume(volume: $volume)';
}


}

/// @nodoc
abstract mixin class $AudioCommandDto_SetVolumeCopyWith<$Res> implements $AudioCommandDtoCopyWith<$Res> {
  factory $AudioCommandDto_SetVolumeCopyWith(AudioCommandDto_SetVolume value, $Res Function(AudioCommandDto_SetVolume) _then) = _$AudioCommandDto_SetVolumeCopyWithImpl;
@useResult
$Res call({
 double volume
});




}
/// @nodoc
class _$AudioCommandDto_SetVolumeCopyWithImpl<$Res>
    implements $AudioCommandDto_SetVolumeCopyWith<$Res> {
  _$AudioCommandDto_SetVolumeCopyWithImpl(this._self, this._then);

  final AudioCommandDto_SetVolume _self;
  final $Res Function(AudioCommandDto_SetVolume) _then;

/// Create a copy of AudioCommandDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? volume = null,}) {
  return _then(AudioCommandDto_SetVolume(
volume: null == volume ? _self.volume : volume // ignore: cast_nullable_to_non_nullable
as double,
  ));
}


}

/// @nodoc
mixin _$PlaybackEventDto {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is PlaybackEventDto);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'PlaybackEventDto()';
}


}

/// @nodoc
class $PlaybackEventDtoCopyWith<$Res>  {
$PlaybackEventDtoCopyWith(PlaybackEventDto _, $Res Function(PlaybackEventDto) __);
}


/// Adds pattern-matching-related methods to [PlaybackEventDto].
extension PlaybackEventDtoPatterns on PlaybackEventDto {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( PlaybackEventDto_StateChanged value)?  stateChanged,TResult Function( PlaybackEventDto_PositionUpdated value)?  positionUpdated,TResult Function( PlaybackEventDto_TrackChanged value)?  trackChanged,TResult Function( PlaybackEventDto_TrackFinished value)?  trackFinished,TResult Function( PlaybackEventDto_QueueUpdated value)?  queueUpdated,TResult Function( PlaybackEventDto_SpeedChanged value)?  speedChanged,TResult Function( PlaybackEventDto_Notice value)?  notice,TResult Function( PlaybackEventDto_Error value)?  error,required TResult orElse(),}){
final _that = this;
switch (_that) {
case PlaybackEventDto_StateChanged() when stateChanged != null:
return stateChanged(_that);case PlaybackEventDto_PositionUpdated() when positionUpdated != null:
return positionUpdated(_that);case PlaybackEventDto_TrackChanged() when trackChanged != null:
return trackChanged(_that);case PlaybackEventDto_TrackFinished() when trackFinished != null:
return trackFinished(_that);case PlaybackEventDto_QueueUpdated() when queueUpdated != null:
return queueUpdated(_that);case PlaybackEventDto_SpeedChanged() when speedChanged != null:
return speedChanged(_that);case PlaybackEventDto_Notice() when notice != null:
return notice(_that);case PlaybackEventDto_Error() when error != null:
return error(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( PlaybackEventDto_StateChanged value)  stateChanged,required TResult Function( PlaybackEventDto_PositionUpdated value)  positionUpdated,required TResult Function( PlaybackEventDto_TrackChanged value)  trackChanged,required TResult Function( PlaybackEventDto_TrackFinished value)  trackFinished,required TResult Function( PlaybackEventDto_QueueUpdated value)  queueUpdated,required TResult Function( PlaybackEventDto_SpeedChanged value)  speedChanged,required TResult Function( PlaybackEventDto_Notice value)  notice,required TResult Function( PlaybackEventDto_Error value)  error,}){
final _that = this;
switch (_that) {
case PlaybackEventDto_StateChanged():
return stateChanged(_that);case PlaybackEventDto_PositionUpdated():
return positionUpdated(_that);case PlaybackEventDto_TrackChanged():
return trackChanged(_that);case PlaybackEventDto_TrackFinished():
return trackFinished(_that);case PlaybackEventDto_QueueUpdated():
return queueUpdated(_that);case PlaybackEventDto_SpeedChanged():
return speedChanged(_that);case PlaybackEventDto_Notice():
return notice(_that);case PlaybackEventDto_Error():
return error(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( PlaybackEventDto_StateChanged value)?  stateChanged,TResult? Function( PlaybackEventDto_PositionUpdated value)?  positionUpdated,TResult? Function( PlaybackEventDto_TrackChanged value)?  trackChanged,TResult? Function( PlaybackEventDto_TrackFinished value)?  trackFinished,TResult? Function( PlaybackEventDto_QueueUpdated value)?  queueUpdated,TResult? Function( PlaybackEventDto_SpeedChanged value)?  speedChanged,TResult? Function( PlaybackEventDto_Notice value)?  notice,TResult? Function( PlaybackEventDto_Error value)?  error,}){
final _that = this;
switch (_that) {
case PlaybackEventDto_StateChanged() when stateChanged != null:
return stateChanged(_that);case PlaybackEventDto_PositionUpdated() when positionUpdated != null:
return positionUpdated(_that);case PlaybackEventDto_TrackChanged() when trackChanged != null:
return trackChanged(_that);case PlaybackEventDto_TrackFinished() when trackFinished != null:
return trackFinished(_that);case PlaybackEventDto_QueueUpdated() when queueUpdated != null:
return queueUpdated(_that);case PlaybackEventDto_SpeedChanged() when speedChanged != null:
return speedChanged(_that);case PlaybackEventDto_Notice() when notice != null:
return notice(_that);case PlaybackEventDto_Error() when error != null:
return error(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( PlaybackStateDto state)?  stateChanged,TResult Function( BigInt positionMs,  BigInt? durationMs,  BigInt bufferedBytes,  BigInt? totalBytes)?  positionUpdated,TResult Function( TrackPlaybackMetaDto? meta)?  trackChanged,TResult Function( String trackId)?  trackFinished,TResult Function( QueueSnapshotDto queue)?  queueUpdated,TResult Function( double speed)?  speedChanged,TResult Function( String code,  String message)?  notice,TResult Function( String message)?  error,required TResult orElse(),}) {final _that = this;
switch (_that) {
case PlaybackEventDto_StateChanged() when stateChanged != null:
return stateChanged(_that.state);case PlaybackEventDto_PositionUpdated() when positionUpdated != null:
return positionUpdated(_that.positionMs,_that.durationMs,_that.bufferedBytes,_that.totalBytes);case PlaybackEventDto_TrackChanged() when trackChanged != null:
return trackChanged(_that.meta);case PlaybackEventDto_TrackFinished() when trackFinished != null:
return trackFinished(_that.trackId);case PlaybackEventDto_QueueUpdated() when queueUpdated != null:
return queueUpdated(_that.queue);case PlaybackEventDto_SpeedChanged() when speedChanged != null:
return speedChanged(_that.speed);case PlaybackEventDto_Notice() when notice != null:
return notice(_that.code,_that.message);case PlaybackEventDto_Error() when error != null:
return error(_that.message);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( PlaybackStateDto state)  stateChanged,required TResult Function( BigInt positionMs,  BigInt? durationMs,  BigInt bufferedBytes,  BigInt? totalBytes)  positionUpdated,required TResult Function( TrackPlaybackMetaDto? meta)  trackChanged,required TResult Function( String trackId)  trackFinished,required TResult Function( QueueSnapshotDto queue)  queueUpdated,required TResult Function( double speed)  speedChanged,required TResult Function( String code,  String message)  notice,required TResult Function( String message)  error,}) {final _that = this;
switch (_that) {
case PlaybackEventDto_StateChanged():
return stateChanged(_that.state);case PlaybackEventDto_PositionUpdated():
return positionUpdated(_that.positionMs,_that.durationMs,_that.bufferedBytes,_that.totalBytes);case PlaybackEventDto_TrackChanged():
return trackChanged(_that.meta);case PlaybackEventDto_TrackFinished():
return trackFinished(_that.trackId);case PlaybackEventDto_QueueUpdated():
return queueUpdated(_that.queue);case PlaybackEventDto_SpeedChanged():
return speedChanged(_that.speed);case PlaybackEventDto_Notice():
return notice(_that.code,_that.message);case PlaybackEventDto_Error():
return error(_that.message);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( PlaybackStateDto state)?  stateChanged,TResult? Function( BigInt positionMs,  BigInt? durationMs,  BigInt bufferedBytes,  BigInt? totalBytes)?  positionUpdated,TResult? Function( TrackPlaybackMetaDto? meta)?  trackChanged,TResult? Function( String trackId)?  trackFinished,TResult? Function( QueueSnapshotDto queue)?  queueUpdated,TResult? Function( double speed)?  speedChanged,TResult? Function( String code,  String message)?  notice,TResult? Function( String message)?  error,}) {final _that = this;
switch (_that) {
case PlaybackEventDto_StateChanged() when stateChanged != null:
return stateChanged(_that.state);case PlaybackEventDto_PositionUpdated() when positionUpdated != null:
return positionUpdated(_that.positionMs,_that.durationMs,_that.bufferedBytes,_that.totalBytes);case PlaybackEventDto_TrackChanged() when trackChanged != null:
return trackChanged(_that.meta);case PlaybackEventDto_TrackFinished() when trackFinished != null:
return trackFinished(_that.trackId);case PlaybackEventDto_QueueUpdated() when queueUpdated != null:
return queueUpdated(_that.queue);case PlaybackEventDto_SpeedChanged() when speedChanged != null:
return speedChanged(_that.speed);case PlaybackEventDto_Notice() when notice != null:
return notice(_that.code,_that.message);case PlaybackEventDto_Error() when error != null:
return error(_that.message);case _:
  return null;

}
}

}

/// @nodoc


class PlaybackEventDto_StateChanged extends PlaybackEventDto {
  const PlaybackEventDto_StateChanged({required this.state}): super._();
  

 final  PlaybackStateDto state;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$PlaybackEventDto_StateChangedCopyWith<PlaybackEventDto_StateChanged> get copyWith => _$PlaybackEventDto_StateChangedCopyWithImpl<PlaybackEventDto_StateChanged>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is PlaybackEventDto_StateChanged&&(identical(other.state, state) || other.state == state));
}


@override
int get hashCode {
    return Object.hash(runtimeType,state);
}

@override
String toString() {
    return 'PlaybackEventDto.stateChanged(state: $state)';
}


}

/// @nodoc
abstract mixin class $PlaybackEventDto_StateChangedCopyWith<$Res> implements $PlaybackEventDtoCopyWith<$Res> {
  factory $PlaybackEventDto_StateChangedCopyWith(PlaybackEventDto_StateChanged value, $Res Function(PlaybackEventDto_StateChanged) _then) = _$PlaybackEventDto_StateChangedCopyWithImpl;
@useResult
$Res call({
 PlaybackStateDto state
});




}
/// @nodoc
class _$PlaybackEventDto_StateChangedCopyWithImpl<$Res>
    implements $PlaybackEventDto_StateChangedCopyWith<$Res> {
  _$PlaybackEventDto_StateChangedCopyWithImpl(this._self, this._then);

  final PlaybackEventDto_StateChanged _self;
  final $Res Function(PlaybackEventDto_StateChanged) _then;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? state = null,}) {
  return _then(PlaybackEventDto_StateChanged(
state: null == state ? _self.state : state // ignore: cast_nullable_to_non_nullable
as PlaybackStateDto,
  ));
}


}

/// @nodoc


class PlaybackEventDto_PositionUpdated extends PlaybackEventDto {
  const PlaybackEventDto_PositionUpdated({required this.positionMs, this.durationMs, required this.bufferedBytes, this.totalBytes}): super._();
  

 final  BigInt positionMs;
 final  BigInt? durationMs;
 final  BigInt bufferedBytes;
 final  BigInt? totalBytes;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$PlaybackEventDto_PositionUpdatedCopyWith<PlaybackEventDto_PositionUpdated> get copyWith => _$PlaybackEventDto_PositionUpdatedCopyWithImpl<PlaybackEventDto_PositionUpdated>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is PlaybackEventDto_PositionUpdated&&(identical(other.positionMs, positionMs) || other.positionMs == positionMs)&&(identical(other.durationMs, durationMs) || other.durationMs == durationMs)&&(identical(other.bufferedBytes, bufferedBytes) || other.bufferedBytes == bufferedBytes)&&(identical(other.totalBytes, totalBytes) || other.totalBytes == totalBytes));
}


@override
int get hashCode {
    return Object.hash(runtimeType,positionMs,durationMs,bufferedBytes,totalBytes);
}

@override
String toString() {
    return 'PlaybackEventDto.positionUpdated(positionMs: $positionMs, durationMs: $durationMs, bufferedBytes: $bufferedBytes, totalBytes: $totalBytes)';
}


}

/// @nodoc
abstract mixin class $PlaybackEventDto_PositionUpdatedCopyWith<$Res> implements $PlaybackEventDtoCopyWith<$Res> {
  factory $PlaybackEventDto_PositionUpdatedCopyWith(PlaybackEventDto_PositionUpdated value, $Res Function(PlaybackEventDto_PositionUpdated) _then) = _$PlaybackEventDto_PositionUpdatedCopyWithImpl;
@useResult
$Res call({
 BigInt positionMs, BigInt? durationMs, BigInt bufferedBytes, BigInt? totalBytes
});




}
/// @nodoc
class _$PlaybackEventDto_PositionUpdatedCopyWithImpl<$Res>
    implements $PlaybackEventDto_PositionUpdatedCopyWith<$Res> {
  _$PlaybackEventDto_PositionUpdatedCopyWithImpl(this._self, this._then);

  final PlaybackEventDto_PositionUpdated _self;
  final $Res Function(PlaybackEventDto_PositionUpdated) _then;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? positionMs = null,Object? durationMs = freezed,Object? bufferedBytes = null,Object? totalBytes = freezed,}) {
  return _then(PlaybackEventDto_PositionUpdated(
positionMs: null == positionMs ? _self.positionMs : positionMs // ignore: cast_nullable_to_non_nullable
as BigInt,durationMs: freezed == durationMs ? _self.durationMs : durationMs // ignore: cast_nullable_to_non_nullable
as BigInt?,bufferedBytes: null == bufferedBytes ? _self.bufferedBytes : bufferedBytes // ignore: cast_nullable_to_non_nullable
as BigInt,totalBytes: freezed == totalBytes ? _self.totalBytes : totalBytes // ignore: cast_nullable_to_non_nullable
as BigInt?,
  ));
}


}

/// @nodoc


class PlaybackEventDto_TrackChanged extends PlaybackEventDto {
  const PlaybackEventDto_TrackChanged({this.meta}): super._();
  

 final  TrackPlaybackMetaDto? meta;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$PlaybackEventDto_TrackChangedCopyWith<PlaybackEventDto_TrackChanged> get copyWith => _$PlaybackEventDto_TrackChangedCopyWithImpl<PlaybackEventDto_TrackChanged>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is PlaybackEventDto_TrackChanged&&(identical(other.meta, meta) || other.meta == meta));
}


@override
int get hashCode {
    return Object.hash(runtimeType,meta);
}

@override
String toString() {
    return 'PlaybackEventDto.trackChanged(meta: $meta)';
}


}

/// @nodoc
abstract mixin class $PlaybackEventDto_TrackChangedCopyWith<$Res> implements $PlaybackEventDtoCopyWith<$Res> {
  factory $PlaybackEventDto_TrackChangedCopyWith(PlaybackEventDto_TrackChanged value, $Res Function(PlaybackEventDto_TrackChanged) _then) = _$PlaybackEventDto_TrackChangedCopyWithImpl;
@useResult
$Res call({
 TrackPlaybackMetaDto? meta
});




}
/// @nodoc
class _$PlaybackEventDto_TrackChangedCopyWithImpl<$Res>
    implements $PlaybackEventDto_TrackChangedCopyWith<$Res> {
  _$PlaybackEventDto_TrackChangedCopyWithImpl(this._self, this._then);

  final PlaybackEventDto_TrackChanged _self;
  final $Res Function(PlaybackEventDto_TrackChanged) _then;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? meta = freezed,}) {
  return _then(PlaybackEventDto_TrackChanged(
meta: freezed == meta ? _self.meta : meta // ignore: cast_nullable_to_non_nullable
as TrackPlaybackMetaDto?,
  ));
}


}

/// @nodoc


class PlaybackEventDto_TrackFinished extends PlaybackEventDto {
  const PlaybackEventDto_TrackFinished({required this.trackId}): super._();
  

 final  String trackId;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$PlaybackEventDto_TrackFinishedCopyWith<PlaybackEventDto_TrackFinished> get copyWith => _$PlaybackEventDto_TrackFinishedCopyWithImpl<PlaybackEventDto_TrackFinished>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is PlaybackEventDto_TrackFinished&&(identical(other.trackId, trackId) || other.trackId == trackId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,trackId);
}

@override
String toString() {
    return 'PlaybackEventDto.trackFinished(trackId: $trackId)';
}


}

/// @nodoc
abstract mixin class $PlaybackEventDto_TrackFinishedCopyWith<$Res> implements $PlaybackEventDtoCopyWith<$Res> {
  factory $PlaybackEventDto_TrackFinishedCopyWith(PlaybackEventDto_TrackFinished value, $Res Function(PlaybackEventDto_TrackFinished) _then) = _$PlaybackEventDto_TrackFinishedCopyWithImpl;
@useResult
$Res call({
 String trackId
});




}
/// @nodoc
class _$PlaybackEventDto_TrackFinishedCopyWithImpl<$Res>
    implements $PlaybackEventDto_TrackFinishedCopyWith<$Res> {
  _$PlaybackEventDto_TrackFinishedCopyWithImpl(this._self, this._then);

  final PlaybackEventDto_TrackFinished _self;
  final $Res Function(PlaybackEventDto_TrackFinished) _then;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? trackId = null,}) {
  return _then(PlaybackEventDto_TrackFinished(
trackId: null == trackId ? _self.trackId : trackId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class PlaybackEventDto_QueueUpdated extends PlaybackEventDto {
  const PlaybackEventDto_QueueUpdated({required this.queue}): super._();
  

 final  QueueSnapshotDto queue;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$PlaybackEventDto_QueueUpdatedCopyWith<PlaybackEventDto_QueueUpdated> get copyWith => _$PlaybackEventDto_QueueUpdatedCopyWithImpl<PlaybackEventDto_QueueUpdated>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is PlaybackEventDto_QueueUpdated&&(identical(other.queue, queue) || other.queue == queue));
}


@override
int get hashCode {
    return Object.hash(runtimeType,queue);
}

@override
String toString() {
    return 'PlaybackEventDto.queueUpdated(queue: $queue)';
}


}

/// @nodoc
abstract mixin class $PlaybackEventDto_QueueUpdatedCopyWith<$Res> implements $PlaybackEventDtoCopyWith<$Res> {
  factory $PlaybackEventDto_QueueUpdatedCopyWith(PlaybackEventDto_QueueUpdated value, $Res Function(PlaybackEventDto_QueueUpdated) _then) = _$PlaybackEventDto_QueueUpdatedCopyWithImpl;
@useResult
$Res call({
 QueueSnapshotDto queue
});




}
/// @nodoc
class _$PlaybackEventDto_QueueUpdatedCopyWithImpl<$Res>
    implements $PlaybackEventDto_QueueUpdatedCopyWith<$Res> {
  _$PlaybackEventDto_QueueUpdatedCopyWithImpl(this._self, this._then);

  final PlaybackEventDto_QueueUpdated _self;
  final $Res Function(PlaybackEventDto_QueueUpdated) _then;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? queue = null,}) {
  return _then(PlaybackEventDto_QueueUpdated(
queue: null == queue ? _self.queue : queue // ignore: cast_nullable_to_non_nullable
as QueueSnapshotDto,
  ));
}


}

/// @nodoc


class PlaybackEventDto_SpeedChanged extends PlaybackEventDto {
  const PlaybackEventDto_SpeedChanged({required this.speed}): super._();
  

 final  double speed;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$PlaybackEventDto_SpeedChangedCopyWith<PlaybackEventDto_SpeedChanged> get copyWith => _$PlaybackEventDto_SpeedChangedCopyWithImpl<PlaybackEventDto_SpeedChanged>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is PlaybackEventDto_SpeedChanged&&(identical(other.speed, speed) || other.speed == speed));
}


@override
int get hashCode {
    return Object.hash(runtimeType,speed);
}

@override
String toString() {
    return 'PlaybackEventDto.speedChanged(speed: $speed)';
}


}

/// @nodoc
abstract mixin class $PlaybackEventDto_SpeedChangedCopyWith<$Res> implements $PlaybackEventDtoCopyWith<$Res> {
  factory $PlaybackEventDto_SpeedChangedCopyWith(PlaybackEventDto_SpeedChanged value, $Res Function(PlaybackEventDto_SpeedChanged) _then) = _$PlaybackEventDto_SpeedChangedCopyWithImpl;
@useResult
$Res call({
 double speed
});




}
/// @nodoc
class _$PlaybackEventDto_SpeedChangedCopyWithImpl<$Res>
    implements $PlaybackEventDto_SpeedChangedCopyWith<$Res> {
  _$PlaybackEventDto_SpeedChangedCopyWithImpl(this._self, this._then);

  final PlaybackEventDto_SpeedChanged _self;
  final $Res Function(PlaybackEventDto_SpeedChanged) _then;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? speed = null,}) {
  return _then(PlaybackEventDto_SpeedChanged(
speed: null == speed ? _self.speed : speed // ignore: cast_nullable_to_non_nullable
as double,
  ));
}


}

/// @nodoc


class PlaybackEventDto_Notice extends PlaybackEventDto {
  const PlaybackEventDto_Notice({required this.code, required this.message}): super._();
  

 final  String code;
 final  String message;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$PlaybackEventDto_NoticeCopyWith<PlaybackEventDto_Notice> get copyWith => _$PlaybackEventDto_NoticeCopyWithImpl<PlaybackEventDto_Notice>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is PlaybackEventDto_Notice&&(identical(other.code, code) || other.code == code)&&(identical(other.message, message) || other.message == message));
}


@override
int get hashCode {
    return Object.hash(runtimeType,code,message);
}

@override
String toString() {
    return 'PlaybackEventDto.notice(code: $code, message: $message)';
}


}

/// @nodoc
abstract mixin class $PlaybackEventDto_NoticeCopyWith<$Res> implements $PlaybackEventDtoCopyWith<$Res> {
  factory $PlaybackEventDto_NoticeCopyWith(PlaybackEventDto_Notice value, $Res Function(PlaybackEventDto_Notice) _then) = _$PlaybackEventDto_NoticeCopyWithImpl;
@useResult
$Res call({
 String code, String message
});




}
/// @nodoc
class _$PlaybackEventDto_NoticeCopyWithImpl<$Res>
    implements $PlaybackEventDto_NoticeCopyWith<$Res> {
  _$PlaybackEventDto_NoticeCopyWithImpl(this._self, this._then);

  final PlaybackEventDto_Notice _self;
  final $Res Function(PlaybackEventDto_Notice) _then;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? code = null,Object? message = null,}) {
  return _then(PlaybackEventDto_Notice(
code: null == code ? _self.code : code // ignore: cast_nullable_to_non_nullable
as String,message: null == message ? _self.message : message // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class PlaybackEventDto_Error extends PlaybackEventDto {
  const PlaybackEventDto_Error({required this.message}): super._();
  

 final  String message;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$PlaybackEventDto_ErrorCopyWith<PlaybackEventDto_Error> get copyWith => _$PlaybackEventDto_ErrorCopyWithImpl<PlaybackEventDto_Error>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is PlaybackEventDto_Error&&(identical(other.message, message) || other.message == message));
}


@override
int get hashCode {
    return Object.hash(runtimeType,message);
}

@override
String toString() {
    return 'PlaybackEventDto.error(message: $message)';
}


}

/// @nodoc
abstract mixin class $PlaybackEventDto_ErrorCopyWith<$Res> implements $PlaybackEventDtoCopyWith<$Res> {
  factory $PlaybackEventDto_ErrorCopyWith(PlaybackEventDto_Error value, $Res Function(PlaybackEventDto_Error) _then) = _$PlaybackEventDto_ErrorCopyWithImpl;
@useResult
$Res call({
 String message
});




}
/// @nodoc
class _$PlaybackEventDto_ErrorCopyWithImpl<$Res>
    implements $PlaybackEventDto_ErrorCopyWith<$Res> {
  _$PlaybackEventDto_ErrorCopyWithImpl(this._self, this._then);

  final PlaybackEventDto_Error _self;
  final $Res Function(PlaybackEventDto_Error) _then;

/// Create a copy of PlaybackEventDto
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? message = null,}) {
  return _then(PlaybackEventDto_Error(
message: null == message ? _self.message : message // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

// dart format on
