# Included by whisper.cpp's and ggml's project() calls: whisper-rs-sys passes CMAKE_* variables on.

# cmake-rs replaces CMake's release flags for MSVC and leaves out the optimization and NDEBUG.
function(alpha2_restore_release_flags)
  foreach(lang C CXX)
    if(NOT "${CMAKE_${lang}_FLAGS_RELEASE}" MATCHES "[-/]O[12x]")
      set(CMAKE_${lang}_FLAGS_RELEASE "${CMAKE_${lang}_FLAGS_RELEASE} /O2 /Ob2 /DNDEBUG" PARENT_SCOPE)
    endif()
  endforeach()
endfunction()

function(alpha2_replace_in file what from to)
  set(source "${PROJECT_SOURCE_DIR}/${file}")
  file(READ "${source}" text)
  string(FIND "${text}" "${to}" done)
  if(NOT done EQUAL -1)
    return()
  endif()
  string(FIND "${text}" "${from}" at)
  if(at EQUAL -1)
    message(FATAL_ERROR "${file} no longer has the ${what} that transcribe's cmake/whisper.cmake replaces; remove that replacement")
  endif()
  string(REPLACE "${from}" "${to}" text "${text}")
  file(WRITE "${source}" "${text}")
endfunction()

# whisper-rs-sys names every directory under the build directory in rustc's command line, which
# Windows limits to 32767 characters; what is not linked goes beside it.
cmake_path(GET CMAKE_BINARY_DIR PARENT_PATH alpha2_beside_build)

function(alpha2_fetch name url sha256)
  set(directory "${alpha2_beside_build}/fetched/${name}")
  if(EXISTS "${directory}")
    return()
  endif()
  set(archive "${directory}.archive")
  file(DOWNLOAD "${url}" "${archive}" EXPECTED_HASH "SHA256=${sha256}" TLS_VERIFY ON)
  file(ARCHIVE_EXTRACT INPUT "${archive}" DESTINATION "${directory}.partial")
  foreach(inner IN LISTS ARGN)
    file(ARCHIVE_EXTRACT INPUT "${directory}.partial/${inner}" DESTINATION "${directory}.partial")
  endforeach()
  file(RENAME "${directory}.partial" "${directory}")
  file(REMOVE "${archive}")
endfunction()

function(alpha2_provide_vulkan_build_tools)
  alpha2_fetch(vulkan-headers
    "https://github.com/KhronosGroup/Vulkan-Headers/archive/refs/tags/vulkan-sdk-1.4.313.0.tar.gz"
    20743c99a96c07290f24377360e7a12bdd2c465ba202e0c7ef2ec25d446cf61d)
  set(headers "${alpha2_beside_build}/fetched/vulkan-headers/Vulkan-Headers-vulkan-sdk-1.4.313.0/include")
  if(CMAKE_HOST_WIN32)
    alpha2_fetch(glslc
      "https://repo.msys2.org/mingw/ucrt64/mingw-w64-ucrt-x86_64-shaderc-2025.2-2-any.pkg.tar.zst"
      7c6d6f0620ba6b8413515686a9ee18cafb34e9ba5a9c55034b6a3c92f9d98f2a)
    set(glslc "${alpha2_beside_build}/fetched/glslc/ucrt64/bin/glslc.exe")
  else()
    alpha2_fetch(glslc
      "https://packages.lunarg.com/vulkan/pool/main/s/shaderc/shaderc_2025.2~rc1-1lunarg22.04-1_amd64.deb"
      53a024e2939e13e86caa49930450f38fdfbc528e129d8ecffc142d7e5ff27d5c
      data.tar.zst)
    set(glslc "${alpha2_beside_build}/fetched/glslc/usr/bin/glslc")
  endif()
  set(Vulkan_INCLUDE_DIR "${headers}" CACHE PATH "" FORCE)
  set(Vulkan_GLSLC_EXECUTABLE "${glslc}" CACHE FILEPATH "" FORCE)
endfunction()

# whisper-rs-sys links the Vulkan loader by name; this empty library takes the name, and
# src/vulkan_loader.rs has the functions ggml calls without its dispatcher, under other names.
function(alpha2_keep_the_vulkan_loader_unlinked)
  set(name vulkan)
  if(WIN32)
    set(name vulkan-1)
  endif()
  file(WRITE "${CMAKE_BINARY_DIR}/no-vulkan-loader.c" "int alpha2_no_vulkan_loader;\n")
  add_library(alpha2-no-vulkan-loader STATIC "${CMAKE_BINARY_DIR}/no-vulkan-loader.c")
  set_target_properties(alpha2-no-vulkan-loader PROPERTIES OUTPUT_NAME "${name}")
  set(Vulkan_LIBRARY "${name}" CACHE FILEPATH "" FORCE)
  foreach(function vkGetInstanceProcAddr vkGetPhysicalDeviceFeatures2 vkCmdCopyBuffer)
    add_compile_definitions("${function}=alpha2_transcribe_${function}")
  endforeach()
endfunction()

if(MSVC)
  alpha2_restore_release_flags()
  # CMake adds /MD by itself where policy CMP0091 is NEW, as ggml's Vulkan directory asks.
  if("$ENV{CARGO_CFG_TARGET_FEATURE}" MATCHES "(^|,)crt-static(,|$)")
    set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreaded)
  endif()
endif()
if(PROJECT_NAME STREQUAL "whisper.cpp")
  # whisper.cpp 1.8.3 asserts that its DTW median filter is narrower than the decoded stretch;
  # its master branch narrows the filter instead.
  alpha2_replace_in(src/whisper.cpp "DTW median filter assert"
    "    WHISPER_ASSERT(filter_width < a->ne[2]);\n"
    "    if (filter_width >= a->ne[2]) {\n        filter_width = (a->ne[2] % 2) ? (int) a->ne[2] - 2 : (int) a->ne[2] - 1;\n        if (filter_width < 1) {\n            filter_width = 1;\n        }\n    }\n    WHISPER_ASSERT(filter_width < a->ne[2] || filter_width == 1);\n")
  # whisper.cpp deletes a context whose model failed to load without freeing the model's buffers,
  # and ggml's Metal device asserts at exit that every buffer was freed.
  alpha2_replace_in(src/whisper.cpp "model load failure's delete"
    "        WHISPER_LOG_ERROR(\"%s: failed to load model\\n\", __func__);\n        delete ctx;\n"
    "        WHISPER_LOG_ERROR(\"%s: failed to load model\\n\", __func__);\n        whisper_free(ctx);\n")
  if(GGML_VULKAN AND NOT TARGET alpha2-no-vulkan-loader)
    alpha2_provide_vulkan_build_tools()
    alpha2_keep_the_vulkan_loader_unlinked()
    # ggml's Vulkan backend throws the driver's errors through whisper.cpp's C functions.
    alpha2_replace_in(src/whisper.cpp "definition of whisper_init_from_file_with_params_no_state"
      "struct whisper_context * whisper_init_from_file_with_params_no_state(const char * path_model, struct whisper_context_params params) {\n"
      "static struct whisper_context * whisper_unguarded_init_from_file_with_params_no_state(const char * path_model, struct whisper_context_params params);\nstruct whisper_context * whisper_init_from_file_with_params_no_state(const char * path_model, struct whisper_context_params params) {\n    try {\n        return whisper_unguarded_init_from_file_with_params_no_state(path_model, params);\n    } catch (const std::exception & error) {\n        WHISPER_LOG_ERROR(\"%s: %s\\n\", __func__, error.what());\n        return nullptr;\n    }\n}\nstatic struct whisper_context * whisper_unguarded_init_from_file_with_params_no_state(const char * path_model, struct whisper_context_params params) {\n")
    alpha2_replace_in(src/whisper.cpp "definition of whisper_init_state"
      "struct whisper_state * whisper_init_state(whisper_context * ctx) {\n"
      "static struct whisper_state * whisper_unguarded_init_state(whisper_context * ctx);\nstruct whisper_state * whisper_init_state(whisper_context * ctx) {\n    try {\n        return whisper_unguarded_init_state(ctx);\n    } catch (const std::exception & error) {\n        WHISPER_LOG_ERROR(\"%s: %s\\n\", __func__, error.what());\n        return nullptr;\n    }\n}\nstatic struct whisper_state * whisper_unguarded_init_state(whisper_context * ctx) {\n")
    alpha2_replace_in(src/whisper.cpp "definition of whisper_full_with_state"
      "int whisper_full_with_state(\n        struct whisper_context * ctx,\n          struct whisper_state * state,\n    struct whisper_full_params   params,\n                   const float * samples,\n                           int   n_samples) {\n"
      "static int whisper_unguarded_full_with_state(\n        struct whisper_context * ctx,\n          struct whisper_state * state,\n    struct whisper_full_params   params,\n                   const float * samples,\n                           int   n_samples);\nint whisper_full_with_state(\n        struct whisper_context * ctx,\n          struct whisper_state * state,\n    struct whisper_full_params   params,\n                   const float * samples,\n                           int   n_samples) {\n    try {\n        return whisper_unguarded_full_with_state(ctx, state, params, samples, n_samples);\n    } catch (const std::exception & error) {\n        WHISPER_LOG_ERROR(\"%s: %s\\n\", __func__, error.what());\n        return -20;\n    }\n}\nstatic int whisper_unguarded_full_with_state(\n        struct whisper_context * ctx,\n          struct whisper_state * state,\n    struct whisper_full_params   params,\n                   const float * samples,\n                           int   n_samples) {\n")
    # whisper.cpp loads weights into tensors it could not allocate, and ggml asserts.
    alpha2_replace_in(src/whisper.cpp "unchecked weight buffer"
      "size_main / 1e6);\n        }\n    }\n\n    // load weights\n    {\n        size_t total_size = 0;\n\n        model.n_loaded = 0;\n"
      "size_main / 1e6);\n        } else {\n            return false;\n        }\n    }\n\n    // load weights\n    {\n        size_t total_size = 0;\n\n        model.n_loaded = 0;\n")
    # ggml reads the buffers of a graph it could not reserve memory for.
    alpha2_replace_in(ggml/src/ggml-backend.cpp "unchecked graph reservation"
      "        ggml_gallocr_reserve_n(sched->galloc, &sched->graph, sched->node_backend_ids, sched->leaf_backend_ids);\n        if (!ggml_gallocr_alloc_graph(sched->galloc, &sched->graph)) {\n"
      "        if (!ggml_gallocr_reserve_n(sched->galloc, &sched->graph, sched->node_backend_ids, sched->leaf_backend_ids) ||\n            !ggml_gallocr_alloc_graph(sched->galloc, &sched->graph)) {\n")
    # MSBuild refuses paths over 260 characters, which the shader generator's own build reaches.
    alpha2_replace_in(ggml/src/ggml-vulkan/CMakeLists.txt "shader generator's build directory"
      "        SOURCE_DIR \${CMAKE_CURRENT_SOURCE_DIR}/vulkan-shaders\n"
      "        SOURCE_DIR \${CMAKE_CURRENT_SOURCE_DIR}/vulkan-shaders\n        BINARY_DIR \${CMAKE_BINARY_DIR}/../shaders-gen\n")
  endif()
endif()
