<?php

// Versioned UUIDs and regex checks; explicit overrides keep canonical UUID syntax and Rust anchors.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$translations = require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', $translations);
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$fixtures = [];
$record = function ($rule, $argument, $classicArgument, $input, $nullable, $override = null) use ($factory, &$fixtures, $translations) {
    $rules = [$argument === null ? $rule : $rule.':'.$classicArgument];
    if ($nullable) { $rules[] = 'nullable'; }
    $errors = (object) $factory->make($input, ['value' => $rules], [], ['value' => 'Value'])->errors()->messages();
    $fixture = ['rule' => $rule, 'argument' => $argument, 'nullable' => $nullable, 'input' => (object) $input, 'errors' => $errors];
    if ($override !== null) {
        $omegaErrors = $override ? (object) [] : (object) ['value' => [str_replace(':attribute', 'Value', $translations[$rule])]];
        if ($omegaErrors != $errors) { $fixture['omega_errors'] = $omegaErrors; }
    }
    $fixtures[] = $fixture;
};
$empty = [[], ['value' => null], ['value' => ''], ['value' => " \t\n"]];
$values = [false, true, 0, 12, 12.5, [], ['x'], (object) ['x' => 'y'],
    'text', '00000000-0000-0000-0000-000000000000', 'ffffffff-ffff-ffff-ffff-ffffffffffff'];
for ($version = 0; $version <= 9; $version++) {
    foreach (['8', '9', 'a', 'b', '0', '7', 'c', 'f'] as $variant) {
        $id = '550e8400-e29b-'.$version.'1d4-'.$variant.'716-446655440000';
        array_push($values, $id, strtoupper($id));
    }
}
foreach (['550e8400-e29b-41d4-a716-446655440000', '01890f47-6a80-7cc0-8000-000000000000'] as $id) {
    array_push($values, str_replace('-', '', $id), '{'.$id.'}', 'urn:uuid:'.$id, " $id ", "$id\n", "$id\0");
}
foreach ([null, ...range(0, 8)] as $version) {
    foreach ([false, true] as $nullable) {
        foreach ([...$empty, ...array_map(fn ($value) => ['value' => $value], $values)] as $input) {
            $value = $input['value'] ?? null;
            $override = $version !== null && is_string($value) && trim($value) !== ''
                && ! preg_match('/^[\da-fA-F]{8}-[\da-fA-F]{4}-[\da-fA-F]{4}-[\da-fA-F]{4}-[\da-fA-F]{12}$/D', $value)
                ? false : null;
            $record('uuid', $version, $version, $input, $nullable, $override);
        }
    }
}
$values = [false, true, null, 0, 12, -12, 12.5, 100000000000000.0, 0.000001, [], ['x'],
    (object) ['x' => 'y'], 'abc', 'ABC', 'preabcpost', 'abc123', '12', '-12', '1.5', 'admin', 'ROOT',
    'é', 'é', '123', '１２３', "abc\n", "x\nabc\ny", "ab\0c", 'x,y', 'a/b', '😀'];
foreach ([
    ['abc', '/abc/'],
    ['(?i)abc', '/abc/i'],
    ['\A[A-Z]{3}-[0-9]{4}\z', '/\A[A-Z]{3}-[0-9]{4}\z/'],
    ['\A[0-9]+\z', '/\A[0-9]+\z/'],
    ['\A\p{L}+\z', '/\A\p{L}+\z/u'],
    ['admin|root', '/admin|root/'],
    ['(?m)^abc$', '/^abc$/m'],
    ['(?s)a.c', '/a.c/s'],
    ['x,y|a/b', '~x,y|a/b~'],
    ['', '//'],
    ['^abc$', '/^abc$/'],
] as [$pattern, $classicPattern]) {
    foreach (['regex', 'not_regex'] as $rule) {
        foreach ([false, true] as $nullable) {
            foreach ([...$empty, ...array_map(fn ($value) => ['value' => $value], $values)] as $input) {
                $override = $pattern === '^abc$' && ($input['value'] ?? null) === "abc\n"
                    ? $rule === 'not_regex' : null;
                $record($rule, $pattern, $classicPattern, $input, $nullable, $override);
            }
        }
    }
}
file_put_contents(__DIR__.'/validation-patterns.json', "[\n".implode(",\n", array_map(fn ($fixture) => json_encode($fixture, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES | JSON_PRESERVE_ZERO_FRACTION), $fixtures))."\n]\n");
