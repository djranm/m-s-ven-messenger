#
# macOS build of the msv_bridge FFI plugin. An Xcode script phase builds
# core/msv-bridge as a static library for the active architectures
# (build_rust.sh) and it is force-loaded into this pod's framework, which
# flutter_rust_bridge opens as msv_bridge.framework/msv_bridge (the same
# layout cargokit uses).
#
Pod::Spec.new do |s|
  s.name             = 'msv_bridge'
  s.version          = '0.1.0'
  s.summary          = 'msv-core (Rust) bridged to Flutter with flutter_rust_bridge.'
  s.description      = 'Builds core/msv-bridge and links it into the app.'
  s.homepage         = 'https://github.com/djranm/m-s-ven-messenger'
  s.license          = { :type => 'AGPL-3.0-or-later' }
  s.author           = { 'm-s-ven' => 'dev@example.invalid' }

  s.source           = { :path => '.' }
  s.source_files     = 'Classes/**/*'
  s.dependency 'FlutterMacOS'

  s.platform = :osx, '10.15'
  s.swift_version = '5.0'

  s.script_phase = {
    :name => 'Build msv-bridge (Rust)',
    :script => 'sh "$PODS_TARGET_SRCROOT/build_rust.sh"',
    :execution_position => :before_compile,
    # cargo decides what is up to date.
    :always_out_of_date => '1',
    # Let Xcode know the static library referenced below is created here.
    :output_files => ['${BUILT_PRODUCTS_DIR}/libmsv_bridge.a'],
  }
  s.pod_target_xcconfig = {
    'DEFINES_MODULE' => 'YES',
    'OTHER_LDFLAGS' => '-force_load ${BUILT_PRODUCTS_DIR}/libmsv_bridge.a',
  }
end
