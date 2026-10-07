<?php

// Shared syntax cases and explicit policy differences from Laravel Classic.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$translations = require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', $translations);
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$fixtures = [];
$record = function ($rule, $value, $schemes = [], $omegaValid = null, $nullable = false, $missing = false) use (&$fixtures, $factory, $translations) {
    $input = $missing ? [] : ['contact' => $value];
    $rules = [$rule.(count($schemes) ? ':'.implode(',', $schemes) : '')];
    if ($nullable) { $rules[] = 'nullable'; }
    $validator = $factory->make($input, ['contact' => $rules], [], ['contact' => 'Contact address']);
    $classic = $validator->errors()->messages();
    $errors = $omegaValid === null ? $classic : ($omegaValid ? [] : ['contact' => [str_replace(':attribute', 'Contact address', $translations[$rule])]]);
    $fixtures[] = ['rule' => $rule, 'schemes' => $schemes, 'nullable' => $nullable,
        'input' => (object) $input, 'classic_errors' => (object) $classic, 'errors' => (object) $errors];
};
foreach (['email', 'url'] as $rule) {
    foreach ([false, true] as $nullable) {
        $record($rule, null, [], null, $nullable, true);
        foreach ([null, '', " \t\n", false, true, 0, 1, [], ['x'], ['a' => 'x']] as $value) {
            $record($rule, $value, [], null, $nullable);
        }
    }
}
foreach ([
    'taylor@example.com', 'Taylor+updates@Sub.Example.COM', 'foo@gmäil.com', '用户@例子.广告',
    "e\u{0301}@example.com", '-name-@example.com', 'user@localhost',
    '"first last"@example.com', '"foo@bar"@example.com', '"foo<bar"@example.com',
    '"你好"@example.com', "\"e\u{0301}\"@example.com", '"literal(comment)"@example.com',
    'not-an-address', '@example.com', 'user@', '.user@example.com', 'user.@example.com', 'user..name@example.com',
    'Taylor <taylor@example.com>', '<taylor@example.com>', 'user@example..com', 'user@-example.com',
    'user@example-.com', 'user@bad_domain.com', 'user@bad+domain.com', 'user@example.com,other@example.com',
    "\"foo\r\nBcc: victim@example.com\"@example.com",
    str_repeat('a', 64).'@example.com',
    str_repeat('é', 32).'@example.com',
    'user@'.str_repeat('a', 63).'.com', 'user@'.str_repeat('a', 64).'.com',
    'user@'.str_repeat('é', 57).'.com',
    str_repeat('a', 64).'@'.str_repeat('b', 63).'.'.str_repeat('c', 63).'.'.str_repeat('d', 62),
] as $value) {
    $record('email', $value);
}
$record('email', '😀@example.com', [], true);
$record('email', str_repeat('a', 64).'@'.str_repeat('b', 63).'.'.str_repeat('c', 63).'.'.str_repeat('d', 61), [], true);
foreach ([str_repeat('a', 65).'@example.com', str_repeat('é', 33).'@example.com', "user\0@example.com"] as $value) {
    $record('email', $value, [], false);
}
$record('email', 'user@'.str_repeat('é', 58).'.com', [], false);
foreach (['user(comment)@example.com', 'user@(comment)example.com', 'user@[127.0.0.1]',
    'user@[IPv6:2001:db8::1]', 'user@example.com.', ' user@example.com', 'user@example.com ',
    "\"foo\tbar\"@example.com"] as $value) {
    $record('email', $value, [], false);
}
foreach ([
    'https://example.com', 'http://localhost:8000/path', 'HTTPS://Example.COM:443/a?b=c#d',
    'https://例子.广告/路径', 'https://127.0.0.1:8080', 'https://[2001:db8::1]/',
    'https://user:password@example.com/path', 'https://example.com/a%20b',
    'https://example.com/?redirect=https://other.example',
    'example.com', '/relative', '//example.com', 'https:example.com', 'https:/example.com',
    'https://', 'https://?query', 'https://#fragment', 'https://[:::1]',
] as $value) {
    $record('url', $value);
}
foreach (['ftp://example.com/file', 'foo://example.com', 'file://example.com/path',
    'https:///example.com', 'https:////example.com', 'https://example.com/a b',
    "https://exa\tmple.com", "https://example.com/\r\npath", ' https://example.com',
    'https://example.com ', 'https://example.com\\path', 'https://example.com/%GG',
    'https://example.com/%', 'https://example.com:65536', 'https://999.999.999.999',
    'https://example.com/"quote"'] as $value) {
    $record('url', $value, [], false);
}
foreach (['https://example.com', 'http://example.com', 'HTTPS://localhost'] as $value) {
    $record('url', $value, ['https']);
}
$record('url', 'ftp://example.com/file', ['ftp']);
$record('url', 'foo://example.com/path', ['https', 'foo']);
file_put_contents(__DIR__.'/validation-addresses.json', json_encode($fixtures, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES | JSON_PRESERVE_ZERO_FRACTION)."\n");
