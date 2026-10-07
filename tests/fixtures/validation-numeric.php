<?php

// Numeric-only equivalents of Laravel Classic's size rules.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php');
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$fixtures = [];
$values = [null, '', " \t\n", false, true, [], ['x'], ['a' => 'x'], 'text', 'NaN', 'inf', '0x10',
    -10, -5, -0.5, 0, 0.1, 0.5, 1, 5, 10, 1000,
    '-5', '-0', '0001', '+1', '.5', '5.', ' 5 ', '1e3', '1e-3',
    '9007199254740992', '9007199254740993', '9007199254740994', '9007199254740993.0',
    '9.007199254740993e15', '18446744073709551615', '18446744073709551616',
    '-170141183460469231731687303715884105728', '340282366920938463463374607431768211455'];
$bounds = ['min_value' => [[-5], [0], [0.1], ['9007199254740993'], ['18446744073709551615']],
    'max_value' => [[-5], [0], [0.1], ['9007199254740993'], ['18446744073709551615']],
    'between' => [[-5, 5], [0, 0.5], [0.1, 0.1], ['9007199254740993', '9007199254740993'],
        ['-170141183460469231731687303715884105728', '340282366920938463463374607431768211455']]];
foreach ($bounds as $rule => $argsSets) {
    $classic = match ($rule) { 'min_value' => 'min', 'max_value' => 'max', default => $rule };
    foreach ($argsSets as $args) {
        foreach ([false, true] as $nullable) {
            foreach ([[], ...array_map(fn ($value) => ['quantity' => $value], $values)] as $input) {
                $rules = ['bail', 'numeric', $classic.':'.implode(',', $args)];
                if ($nullable) { $rules[] = 'nullable'; }
                $validator = $factory->make($input, ['quantity' => $rules], [], ['quantity' => 'Quantity']);
                $fixtures[] = ['rule' => $rule, 'args' => $args, 'nullable' => $nullable,
                    'input' => (object) $input, 'errors' => (object) $validator->errors()->messages()];
            }
        }
    }
}
file_put_contents(__DIR__.'/validation-numeric.json', "[\n".implode(",\n", array_map(fn ($fixture) => json_encode($fixture, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES | JSON_PRESERVE_ZERO_FRACTION), $fixtures))."\n]\n");
