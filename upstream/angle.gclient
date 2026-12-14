# Only the standalone Metal targets are built by cargo aim.
solutions = [{
    "name": ".",
    "url": "https://chromium.googlesource.com/angle/angle.git",
    "managed": False,
    "custom_vars": {
        "checkout_angle_cl_deps": False,
        "checkout_angle_dawn_deps": False,
    },
    "custom_deps": {
        "third_party/VK-GL-CTS/src": None,
        "third_party/catapult": None,
    },
}]
